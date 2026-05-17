use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};
use std::rc::Rc;
use std::sync::Arc;

use ts4::compiler::{
    AllocationBehavior, AllocationFamily, AllocationSiteId, AotFunctionLayout,
    AotFunctionLayoutSeed, AotImageFunction, AotSafepointLayout, AotSafepointLayoutSeed,
    AsyncActivationCapture, AsyncSplitConfig, AsyncSplitValueSource, BlockId,
    CURRENT_IR_COMPATIBILITY_VERSION,
    CURRENT_METADATA_LAYOUT_VERSION, CallAbi, CallTarget, CallableMetadataId,
    ClosureEnvironmentSource, ClosureInitEntrypoint, CodeLinkResolver, CodeSymbolRegistry,
    DebugFrame, DebugLocation, DebugOriginCodeOffset, DebugSite,
    DynamicFunctionConstructorParameter, DynamicLexicalBinding, DynamicLexicalEnvironment,
    EffectBundle, EnvironmentContract, EnvironmentSlotId, EscapeReason, ExceptionBehavior,
    F64BinaryOp, F64CompareOp,
    FRONTEND_RUNTIME_HELPER_ARRAY_LENGTH, FRONTEND_RUNTIME_HELPER_ARRAY_REST,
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
    FRONTEND_RUNTIME_HELPER_STORE_ARRAY_ELEMENT, FRONTEND_RUNTIME_HELPER_STORE_NAMED_PROPERTY,
    FRONTEND_RUNTIME_HELPER_STORE_NAMED_PROPERTY_STRICT,
    FRONTEND_RUNTIME_HELPER_STORE_TYPED_ARRAY_ELEMENT, FRONTEND_RUNTIME_HELPER_TYPED_ARRAY_LENGTH,
    FieldId, ForeignCallEntrypoint, ForeignCallTarget, FrontendLoweringError,
    FrontendStringLiteralPool,
    FrontendMemberSlotBinding, GeneratorAbruptResumeTargets, GeneratorObjectCapture,
    GeneratorSplitConfig, GuardSlowPathEntrypoint, HeapEdgeKind, HirBlock, HirFunction,
    HirOperation, HirOperationKind, HirTerminator, HirTerminatorKind, HostEntryAdapterSpec,
    HostEntryEntrypoint, I32BinaryOp, InlineCallFrame, JitCacheInvalidation, JitCodeCache,
    JitCodeCacheConfig, JitCodeHandle, JitFragmentKind, JitOptimizationTier, JitParseGoal,
    JitSemanticKey, JitToolingPinKind, JsCallEntrypoint, JsCallTarget, KnownCallTarget,
    LirInstruction, LoweredWriteBarrierKind, LoweringOrigin, MachineCodeRelocation,
    MachineCodeRelocationKind, MachineCodeRelocationTarget, MachineCodeSection, MemoryLocation,
    MirBlock, MirDebugRecordDerivation, MirFunction, MirInliningConfig, MirInstruction,
    MirInstructionKind, MirTerminator, MirTerminatorKind, RememberedSetFastPath,
    RuntimeHelperBodyArgument, RuntimeHelperEntrypoint, RuntimeHelperEntrypointArgument,
    RuntimeHelperId, RuntimeSymbolTarget, SafepointBehavior, SafepointId, SatbPreWriteFastPath,
    StackMapRootBinding, StackMapValueLocation, ValueId, ValueRefinement,
    VersionTokenId, WriteBarrierEntrypoint, WriteBarrierPlan, analyze_mir_escapes,
    build_aot_image_spec, derive_aot_function_layout, derive_debug_record_from_mir, emit_aot_image,
    emit_aot_image_with_mir_debug, install_aot_image, install_jit_fragment,
    install_linked_aot_image, lower_bounds_check_guards, lower_closure_inits,
    lower_foreign_calls, lower_frontend_function_to_hir,
    lower_frontend_function_to_hir_with_string_pool,
    lower_frontend_script_to_hir,
    lower_hir_to_mir, lower_js_calls, lower_mir_to_lir, lower_refinement_guards,
    lower_runtime_helper_calls, lower_write_barriers,
    optimize_mir, optimize_mir_with_call_target_evidence, optimize_mir_with_managed_inlining,
    plan_closure_inits, plan_foreign_calls, plan_host_entry_adapter, plan_js_calls,
    plan_runtime_helper_calls, prepare_aot_image, prepare_aot_image_with_mir_debug,
    prepare_dynamic_code_frontend, prepare_dynamic_code_frontend_with_constructor_parameters,
    prepare_dynamic_code_frontend_with_prepared_ambient,
    prepare_dynamic_code_frontend_with_prepared_ambient_and_constructor_parameters,
    split_async_resume_function, split_generator_resume_function, verify_hir_function,
    verify_mir_function,
};
use ts4::frontend::{
    AmbientDeclarationSource, CheckedCallTargetLowering, CheckedMemberSlotEvidenceKind,
    CheckedType, DeclarationKind, FileId, JsxMode, ParseGoal, ParseOptions,
    ReceiverMethodProofKind, ReceiverMethodSlotGuard, ReceiverMethodSlotGuardKind,
    ReceiverPropertyProofKind, ReceiverSlotGuardRequirement, SourceText, SyntaxNodeKind,
    TextSpan, TrackedTypeSet, bind_parsed_source, check_parsed_source,
    lower_checked_call_target_evidence, parse_source, prepare_ambient_declarations,
};
use ts4::compiler::frontend_lowering::FRONTEND_RUNTIME_HELPER_AWAIT_VALUE;
use ts4::runtime::dynamic_code::{
    DirectEvalSite, DynamicCodeKind, DynamicCodeRequest, DynamicFunctionObject,
    GeneratedModuleExportKind, GeneratedModuleObject, GeneratedModuleState, GeneratedSourceOrigin,
};
use ts4::runtime::gc::aot_stack_map_registry::{
    AotImageBuilder, AotImageRegistry, CodeDebugLocation, CodeDebugRecord, StackMapLocationKind,
    StackMapRootKind, UnwindRecord, UnwindRegisterRestore, UnwindValueRule,
};
use ts4::runtime::gc::handle_scope::{HandleScopeFlags, NativeFrameKind};
use ts4::runtime::gc::pause_telemetry::GeneratedSafepointPollKind;
use ts4::runtime::host_wait::{HostWaitKind, HostWaitSite};

fn debug_site(function_name: &str, debug_record_id: u32, line: u32, column: u32) -> DebugSite {
    DebugSite::new(
        DebugFrame::new(function_name).with_debug_record_id(debug_record_id),
        DebugLocation::new(line, column),
    )
}

fn checked_typescript_script(text: &str) -> (SourceText, ts4::frontend::CheckedSource) {
    let (source, _, _, checked) = parsed_checked_typescript_script(text);
    (source, checked)
}

fn parsed_checked_typescript_script(
    text: &str,
) -> (
    SourceText,
    ts4::frontend::ParsedSource,
    ts4::frontend::BoundSource,
    ts4::frontend::CheckedSource,
) {
    let source = SourceText::new(FileId::new(1), text);
    let parsed = parse_source(
        &source,
        ParseOptions::typescript(ParseGoal::Script, JsxMode::Disabled),
    )
    .expect("frontend parsing should succeed");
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
    assert!(bound.diagnostics.is_empty(), "{:#?}", bound.diagnostics);
    let checked = check_parsed_source(&source, &parsed, &bound);
    (source, parsed, bound, checked)
}

fn parsed_checked_typescript_module(
    text: &str,
) -> (
    SourceText,
    ts4::frontend::ParsedSource,
    ts4::frontend::BoundSource,
    ts4::frontend::CheckedSource,
) {
    let source = SourceText::new(FileId::new(1), text);
    let parsed = parse_source(
        &source,
        ParseOptions::typescript(ParseGoal::Module, JsxMode::Disabled),
    )
    .expect("frontend parsing should succeed");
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
    assert!(bound.diagnostics.is_empty(), "{:#?}", bound.diagnostics);
    let checked = check_parsed_source(&source, &parsed, &bound);
    (source, parsed, bound, checked)
}

fn hir_merge_results(function: &HirFunction) -> BTreeSet<ValueId> {
    function
        .blocks
        .iter()
        .flat_map(|block| {
            block
                .operations
                .iter()
                .filter_map(|operation| match operation.kind {
                    HirOperationKind::MergeValue { .. } => operation.result,
                    _ => None,
                })
        })
        .collect()
}

#[test]
fn frontend_lowering_async_functions_emit_resumable_await() {
    let (source, parsed, _, checked) = parsed_checked_typescript_script(
        "async function load(value: number) {\n  return await value;\n}\n",
    );

    let lowered = lower_frontend_function_to_hir(&source, &parsed, &checked, "load", &[])
        .expect("async frontend lowering should succeed");
    verify_hir_function(&lowered.hir).expect("async HIR should verify");

    let entry = lowered
        .hir
        .blocks
        .iter()
        .find(|block| block.id == BlockId::new(0))
        .expect("async function should keep an entry block");
    assert!(entry.operations.iter().any(|operation| matches!(
        operation.kind,
        HirOperationKind::LoadLocation {
            location: MemoryLocation::Field(field),
            ..
        } if field == FieldId::new(0)
    )));
    assert!(entry.operations.iter().any(|operation| matches!(
        operation.kind,
        HirOperationKind::Await { resume_point: 1, .. }
    ) && matches!(operation.effects.allocation, AllocationBehavior::Nursery)
        && matches!(operation.effects.safepoint, SafepointBehavior::Call)));
    assert!(!entry.operations.iter().any(|operation| matches!(
        operation.kind,
        HirOperationKind::Call {
            target: CallTarget::RuntimeHelper(helper),
            ..
        } if helper == FRONTEND_RUNTIME_HELPER_AWAIT_VALUE
    )));
    assert!(lowered.hir.blocks.iter().any(|block| {
        block.id != BlockId::new(0)
            && block
                .operations
                .iter()
                .any(|operation| matches!(
                    operation.kind,
                    HirOperationKind::LoadArgument { index: 3 }
                ))
    }));
}

#[test]
fn frontend_lowering_top_level_await_scripts_emit_resumable_await() {
    let (source, parsed, _, checked) =
        parsed_checked_typescript_module("let value = await 1;\n");

    let lowered = lower_frontend_script_to_hir(&source, &parsed, &checked, "__script", &[])
        .expect("top-level await script lowering should succeed");
    verify_hir_function(&lowered.hir).expect("top-level await HIR should verify");

    assert!(lowered.hir.blocks.iter().any(|block| {
        block.operations.iter().any(|operation| matches!(
            operation.kind,
            HirOperationKind::Await { .. }
        ))
    }));
}

fn mir_merge_results(function: &MirFunction) -> BTreeSet<ValueId> {
    function
        .blocks
        .iter()
        .flat_map(|block| {
            block
                .instructions
                .iter()
                .filter_map(|instruction| match instruction.kind {
                    MirInstructionKind::MergeValue { .. } => instruction.result,
                    _ => None,
                })
        })
        .collect()
}

fn sample_function() -> MirFunction {
    let receiver = ValueId::new(1);
    let payload = ValueId::new(2);
    let allocation = ValueId::new(3);
    let helper_result = ValueId::new(4);

    MirFunction {
        name: "scheduler_tick".to_string(),
        entry: BlockId::new(0),
        environment: EnvironmentContract {
            lexical_shape_id: Some(44),
            direct_eval_visible: true,
            cross_vthread_shared: true,
            lifted_slots: vec![],
        },
        blocks: vec![
            MirBlock::new(
                BlockId::new(0),
                vec![
                    MirInstruction::new(
                        Some(receiver),
                        MirInstructionKind::LoadArgument { index: 0 },
                        EffectBundle::default(),
                    ),
                    MirInstruction::new(
                        Some(payload),
                        MirInstructionKind::LoadArgument { index: 1 },
                        EffectBundle::default(),
                    ),
                    MirInstruction::new(
                        None,
                        MirInstructionKind::StoreLocation {
                            base: receiver,
                            location: MemoryLocation::Field(FieldId::new(0)),
                            value: payload,
                            edge_kind: HeapEdgeKind::TaggedValue,
                        },
                        EffectBundle::default().with_barrier(WriteBarrierPlan::PreAndPost),
                    ),
                    MirInstruction::new(
                        Some(allocation),
                        MirInstructionKind::Allocate {
                            site: AllocationSiteId::new(7),
                            family: AllocationFamily::Environment,
                        },
                        EffectBundle::default()
                            .with_allocation(AllocationBehavior::Nursery)
                            .with_safepoint(SafepointBehavior::AllocationSlowPath),
                    ),
                    MirInstruction::new(
                        Some(helper_result),
                        MirInstructionKind::Call {
                            target: CallTarget::RuntimeHelper(RuntimeHelperId::new(9)),
                            abi: CallAbi::RuntimeSafepoint,
                            args: vec![allocation, payload],
                            host_wait: None,
                        },
                        EffectBundle::default().with_safepoint(SafepointBehavior::Call),
                    ),
                ],
                MirTerminator::new(
                    MirTerminatorKind::Branch {
                        condition: payload,
                        then_target: BlockId::new(1),
                        else_target: BlockId::new(2),
                    },
                    EffectBundle::default(),
                ),
            ),
            MirBlock::new(
                BlockId::new(1),
                Vec::new(),
                MirTerminator::new(
                    MirTerminatorKind::Jump {
                        target: BlockId::new(0),
                        is_loop_backedge: true,
                    },
                    EffectBundle::default().with_safepoint(SafepointBehavior::LoopBackedge),
                ),
            ),
            MirBlock::new(
                BlockId::new(2),
                Vec::new(),
                MirTerminator::new(
                    MirTerminatorKind::Return {
                        value: Some(helper_result),
                    },
                    EffectBundle::default(),
                ),
            ),
        ],
    }
}

#[test]
fn dynamic_frontend_direct_eval_accepts_callable_and_type_only_ambient_metadata() {
    let request = DynamicCodeRequest::direct_eval(
        36,
        705,
        47,
        Some(9),
        0xCC06,
        DirectEvalSite::new("host.ts", 20, 7, 3),
    );
    let lexical_environment = DynamicLexicalEnvironment::new(
        47,
        vec![
            DynamicLexicalBinding::new(
                "handler",
                DeclarationKind::Function,
                CheckedType::Known(TrackedTypeSet::FUNCTION),
                EnvironmentSlotId::new(0),
            ),
            DynamicLexicalBinding::type_only(
                "CounterAlias",
                DeclarationKind::TypeAlias,
                CheckedType::Known(TrackedTypeSet::NUMBER),
            ),
        ],
    );
    let program = prepare_dynamic_code_frontend(
        FileId::new(906),
        "handler(41);\n",
        &request,
        Some(lexical_environment),
    );

    assert!(
        program.parsed.lex_diagnostics.is_empty(),
        "{:#?}",
        program.parsed.lex_diagnostics
    );
    assert!(
        program.parsed.parse_diagnostics.is_empty(),
        "{:#?}",
        program.parsed.parse_diagnostics
    );
    assert!(
        program.bound.diagnostics.is_empty(),
        "{:#?}",
        program.bound.diagnostics
    );
    assert!(
        program.checked.diagnostics.is_empty(),
        "{:#?}",
        program.checked.diagnostics
    );
    let ambient_scope = program
        .bound
        .scope(program.bound.root_scope)
        .parent
        .expect("direct eval root should retain a parent lexical scope");
    assert!(
        program
            .bound
            .lookup_symbol(ambient_scope, "CounterAlias")
            .is_some(),
        "type-only ambient bindings should still be present in the synthetic parent scope"
    );

    let lowered = program
        .lower_to_hir(&[])
        .expect("ambient callable and type metadata should lower through direct eval");
    assert_eq!(
        lowered.hir.environment,
        EnvironmentContract {
            lexical_shape_id: Some(47),
            direct_eval_visible: true,
            cross_vthread_shared: false,
            lifted_slots: vec![EnvironmentSlotId::new(0)],
        }
    );
    assert_eq!(
        lowered.hir.blocks[0]
            .operations
            .iter()
            .filter(|operation| matches!(
                operation.kind,
                HirOperationKind::LoadEnvironmentSlot { slot } if slot == EnvironmentSlotId::new(0)
            ))
            .count(),
        1
    );
}

#[test]
fn generated_module_frontend_surfaces_export_metadata_for_loader_publication() {
    let request = DynamicCodeRequest::generated_module(
        37,
        706,
        Some(11),
        0xCC07,
        88,
        0xFACE,
        Some("virtual/generated.mjs".to_string()),
    );
    let program = prepare_dynamic_code_frontend(
        FileId::new(907),
        "export type CounterAlias = number;\n\
         export interface CounterShape { value: number; }\n\
         export function read(value) { return value; }\n\
         export const current = 44;\n",
        &request,
        None,
    );

    assert!(
        program.parsed.lex_diagnostics.is_empty(),
        "{:#?}",
        program.parsed.lex_diagnostics
    );
    assert!(
        program.parsed.parse_diagnostics.is_empty(),
        "{:#?}",
        program.parsed.parse_diagnostics
    );
    assert!(
        program.bound.diagnostics.is_empty(),
        "{:#?}",
        program.bound.diagnostics
    );
    assert!(
        program.checked.diagnostics.is_empty(),
        "{:#?}",
        program.checked.diagnostics
    );

    let exports = program
        .generated_module_exports()
        .expect("generated modules should surface an export manifest");
    assert_eq!(exports.len(), 4);

    let exported_read = exports
        .iter()
        .find(|export| export.exported_name == "read")
        .expect("function export should be recorded");
    assert_eq!(exported_read.kind, GeneratedModuleExportKind::Local);
    assert_eq!(exported_read.local_name.as_deref(), Some("read"));
    assert_eq!(exported_read.declared_type.as_deref(), Some("function"));
    assert!(!exported_read.type_only);

    let current = exports
        .iter()
        .find(|export| export.exported_name == "current")
        .expect("value export should be recorded");
    assert_eq!(current.declared_type.as_deref(), Some("unknown"));
    assert!(!current.type_only);

    let counter_alias = exports
        .iter()
        .find(|export| export.exported_name == "CounterAlias")
        .expect("type alias export should be recorded");
    assert!(counter_alias.type_only);
    assert_eq!(counter_alias.declared_type.as_deref(), Some("unknown"));

    let counter_shape = exports
        .iter()
        .find(|export| export.exported_name == "CounterShape")
        .expect("interface export should be recorded");
    assert!(counter_shape.type_only);
    assert_eq!(counter_shape.declared_type.as_deref(), Some("unknown"));
}

fn runtime_no_safepoint_function() -> MirFunction {
    let payload = ValueId::new(1);
    let result = ValueId::new(2);

    MirFunction {
        name: "fast_helper".to_string(),
        entry: BlockId::new(0),
        environment: EnvironmentContract::default(),
        blocks: vec![MirBlock::new(
            BlockId::new(0),
            vec![
                MirInstruction::new(
                    Some(payload),
                    MirInstructionKind::LoadArgument { index: 0 },
                    EffectBundle::default(),
                ),
                MirInstruction::new(
                    Some(result),
                    MirInstructionKind::Call {
                        target: CallTarget::RuntimeHelper(RuntimeHelperId::new(33)),
                        abi: CallAbi::RuntimeNoSafepoint,
                        args: vec![payload],
                        host_wait: None,
                    },
                    EffectBundle::default(),
                ),
            ],
            MirTerminator::new(
                MirTerminatorKind::Return {
                    value: Some(result),
                },
                EffectBundle::default(),
            ),
        )],
    }
}

fn managed_direct_function() -> MirFunction {
    let receiver = ValueId::new(1);
    let payload = ValueId::new(2);
    let result = ValueId::new(3);

    MirFunction {
        name: "managed_direct".to_string(),
        entry: BlockId::new(0),
        environment: EnvironmentContract::default(),
        blocks: vec![MirBlock::new(
            BlockId::new(0),
            vec![
                MirInstruction::new(
                    Some(receiver),
                    MirInstructionKind::LoadArgument { index: 0 },
                    EffectBundle::default(),
                ),
                MirInstruction::new(
                    Some(payload),
                    MirInstructionKind::LoadArgument { index: 1 },
                    EffectBundle::default(),
                ),
                MirInstruction::new(
                    Some(result),
                    MirInstructionKind::Call {
                        target: CallTarget::ManagedFunction(77),
                        abi: CallAbi::Managed,
                        args: vec![receiver, payload],
                        host_wait: None,
                    },
                    EffectBundle::default().with_safepoint(SafepointBehavior::Call),
                ),
            ],
            MirTerminator::new(
                MirTerminatorKind::Return {
                    value: Some(result),
                },
                EffectBundle::default(),
            ),
        )],
    }
}

fn managed_indirect_function() -> MirFunction {
    let callee = ValueId::new(1);
    let payload = ValueId::new(2);
    let result = ValueId::new(3);

    MirFunction {
        name: "managed_indirect".to_string(),
        entry: BlockId::new(0),
        environment: EnvironmentContract::default(),
        blocks: vec![MirBlock::new(
            BlockId::new(0),
            vec![
                MirInstruction::new(
                    Some(callee),
                    MirInstructionKind::LoadArgument { index: 0 },
                    EffectBundle::default(),
                ),
                MirInstruction::new(
                    Some(payload),
                    MirInstructionKind::LoadArgument { index: 1 },
                    EffectBundle::default(),
                ),
                MirInstruction::new(
                    Some(result),
                    MirInstructionKind::Call {
                        target: CallTarget::Indirect(callee),
                        abi: CallAbi::Managed,
                        args: vec![payload],
                        host_wait: None,
                    },
                    EffectBundle::default().with_safepoint(SafepointBehavior::Call),
                ),
            ],
            MirTerminator::new(
                MirTerminatorKind::Return {
                    value: Some(result),
                },
                EffectBundle::default(),
            ),
        )],
    }
}

fn jit_entry_function() -> MirFunction {
    let payload = ValueId::new(1);
    let result = ValueId::new(2);

    MirFunction {
        name: "jit_entry".to_string(),
        entry: BlockId::new(0),
        environment: EnvironmentContract::default(),
        blocks: vec![MirBlock::new(
            BlockId::new(0),
            vec![
                MirInstruction::new(
                    Some(payload),
                    MirInstructionKind::LoadArgument { index: 0 },
                    EffectBundle::default(),
                ),
                MirInstruction::new(
                    Some(result),
                    MirInstructionKind::Call {
                        target: CallTarget::JitFragment(501),
                        abi: CallAbi::JitEntry,
                        args: vec![payload],
                        host_wait: None,
                    },
                    EffectBundle::default().with_safepoint(SafepointBehavior::Call),
                ),
            ],
            MirTerminator::new(
                MirTerminatorKind::Return {
                    value: Some(result),
                },
                EffectBundle::default(),
            ),
        )],
    }
}

fn jit_callback_indirect_function() -> MirFunction {
    let callee = ValueId::new(1);
    let payload = ValueId::new(2);
    let result = ValueId::new(3);

    MirFunction {
        name: "jit_callback_indirect".to_string(),
        entry: BlockId::new(0),
        environment: EnvironmentContract::default(),
        blocks: vec![MirBlock::new(
            BlockId::new(0),
            vec![
                MirInstruction::new(
                    Some(callee),
                    MirInstructionKind::LoadArgument { index: 0 },
                    EffectBundle::default(),
                ),
                MirInstruction::new(
                    Some(payload),
                    MirInstructionKind::LoadArgument { index: 1 },
                    EffectBundle::default(),
                ),
                MirInstruction::new(
                    Some(result),
                    MirInstructionKind::Call {
                        target: CallTarget::Indirect(callee),
                        abi: CallAbi::JitCallback,
                        args: vec![payload],
                        host_wait: None,
                    },
                    EffectBundle::default().with_safepoint(SafepointBehavior::Call),
                ),
            ],
            MirTerminator::new(
                MirTerminatorKind::Return {
                    value: Some(result),
                },
                EffectBundle::default(),
            ),
        )],
    }
}

fn foreign_direct_function() -> MirFunction {
    let payload = ValueId::new(1);
    let result = ValueId::new(2);

    MirFunction {
        name: "foreign_direct".to_string(),
        entry: BlockId::new(0),
        environment: EnvironmentContract::default(),
        blocks: vec![MirBlock::new(
            BlockId::new(0),
            vec![
                MirInstruction::new(
                    Some(payload),
                    MirInstructionKind::LoadArgument { index: 0 },
                    EffectBundle::default(),
                ),
                MirInstruction::new(
                    Some(result),
                    MirInstructionKind::Call {
                        target: CallTarget::ForeignFunction(601),
                        abi: CallAbi::Foreign,
                        args: vec![payload],
                        host_wait: None,
                    },
                    EffectBundle::default(),
                ),
            ],
            MirTerminator::new(
                MirTerminatorKind::Return {
                    value: Some(result),
                },
                EffectBundle::default(),
            ),
        )],
    }
}

fn foreign_indirect_function() -> MirFunction {
    let callee = ValueId::new(1);
    let payload = ValueId::new(2);
    let result = ValueId::new(3);

    MirFunction {
        name: "foreign_indirect".to_string(),
        entry: BlockId::new(0),
        environment: EnvironmentContract::default(),
        blocks: vec![MirBlock::new(
            BlockId::new(0),
            vec![
                MirInstruction::new(
                    Some(callee),
                    MirInstructionKind::LoadArgument { index: 0 },
                    EffectBundle::default(),
                ),
                MirInstruction::new(
                    Some(payload),
                    MirInstructionKind::LoadArgument { index: 1 },
                    EffectBundle::default(),
                ),
                MirInstruction::new(
                    Some(result),
                    MirInstructionKind::Call {
                        target: CallTarget::Indirect(callee),
                        abi: CallAbi::Foreign,
                        args: vec![payload],
                        host_wait: None,
                    },
                    EffectBundle::default(),
                ),
            ],
            MirTerminator::new(
                MirTerminatorKind::Return {
                    value: Some(result),
                },
                EffectBundle::default(),
            ),
        )],
    }
}

fn blocking_foreign_wait_site() -> HostWaitSite {
    HostWaitSite::new(HostWaitKind::AddonShim, "uv.fs.read")
        .with_native_safe(true)
        .with_interruptible(true)
}

fn host_callback_wait_site() -> HostWaitSite {
    HostWaitSite::new(HostWaitKind::HostCallback, "uv.fs.read.ready").with_interruptible(true)
}

fn blocking_foreign_function() -> MirFunction {
    let payload = ValueId::new(1);
    let result = ValueId::new(2);

    MirFunction {
        name: "blocking_foreign".to_string(),
        entry: BlockId::new(0),
        environment: EnvironmentContract::default(),
        blocks: vec![MirBlock::new(
            BlockId::new(0),
            vec![
                MirInstruction::new(
                    Some(payload),
                    MirInstructionKind::LoadArgument { index: 0 },
                    EffectBundle::default(),
                ),
                MirInstruction::new(
                    Some(result),
                    MirInstructionKind::Call {
                        target: CallTarget::ForeignFunction(602),
                        abi: CallAbi::Foreign,
                        args: vec![payload],
                        host_wait: Some(blocking_foreign_wait_site()),
                    },
                    EffectBundle::default(),
                ),
            ],
            MirTerminator::new(
                MirTerminatorKind::Return {
                    value: Some(result),
                },
                EffectBundle::default(),
            ),
        )],
    }
}

fn host_entry_managed_direct_spec() -> HostEntryAdapterSpec {
    HostEntryAdapterSpec {
        helper_id: RuntimeHelperId::new(211),
        abi: CallAbi::Managed,
        target: CallTarget::ManagedFunction(77),
        args: vec![ValueId::new(1), ValueId::new(2)],
        result: Some(ValueId::new(3)),
        host_wait: None,
    }
}

fn host_entry_jit_indirect_spec() -> HostEntryAdapterSpec {
    HostEntryAdapterSpec {
        helper_id: RuntimeHelperId::new(212),
        abi: CallAbi::JitEntry,
        target: CallTarget::Indirect(ValueId::new(4)),
        args: vec![ValueId::new(5)],
        result: Some(ValueId::new(6)),
        host_wait: None,
    }
}

fn host_entry_waiting_callback_spec() -> HostEntryAdapterSpec {
    HostEntryAdapterSpec {
        helper_id: RuntimeHelperId::new(213),
        abi: CallAbi::Managed,
        target: CallTarget::ManagedFunction(91),
        args: vec![ValueId::new(7)],
        result: Some(ValueId::new(8)),
        host_wait: Some(host_callback_wait_site()),
    }
}

fn stack_map_derivation_function() -> MirFunction {
    let payload = ValueId::new(1);
    let environment = ValueId::new(2);
    let helper_result = ValueId::new(3);

    MirFunction {
        name: "stack_map_derivation".to_string(),
        entry: BlockId::new(0),
        environment: EnvironmentContract::default(),
        blocks: vec![MirBlock::new(
            BlockId::new(0),
            vec![
                MirInstruction::new(
                    Some(payload),
                    MirInstructionKind::LoadArgument { index: 0 },
                    EffectBundle::default(),
                ),
                MirInstruction::new(
                    Some(environment),
                    MirInstructionKind::Allocate {
                        site: AllocationSiteId::new(22),
                        family: AllocationFamily::Environment,
                    },
                    EffectBundle::default()
                        .with_allocation(AllocationBehavior::Nursery)
                        .with_safepoint(SafepointBehavior::AllocationSlowPath),
                ),
                MirInstruction::new(
                    Some(helper_result),
                    MirInstructionKind::Call {
                        target: CallTarget::RuntimeHelper(RuntimeHelperId::new(71)),
                        abi: CallAbi::RuntimeSafepoint,
                        args: vec![environment],
                        host_wait: None,
                    },
                    EffectBundle::default().with_safepoint(SafepointBehavior::Call),
                ),
            ],
            MirTerminator::new(
                MirTerminatorKind::Return {
                    value: Some(payload),
                },
                EffectBundle::default(),
            ),
        )],
    }
}

fn single_call_layout(
    function_id: u32,
    frame_size: u32,
    roots: Vec<StackMapRootBinding>,
) -> AotFunctionLayout {
    AotFunctionLayout {
        function_id,
        begin_offset: 0,
        end_offset: 32,
        unwind_record_id: function_id + 1000,
        unwind: unwind_record(function_id + 1000),
        debug_record: debug_record(
            function_id,
            function_id + 2000,
            0,
            "tests/compiler_ir.ts",
            format!("fn_{function_id}"),
            10,
        ),
        safepoints: vec![AotSafepointLayout {
            id: SafepointId::new(1),
            code_offset: 8,
            frame_size,
            roots,
        }],
    }
}

fn single_call_layout_at(
    function_id: u32,
    begin_offset: u32,
    frame_size: u32,
    roots: Vec<StackMapRootBinding>,
) -> AotFunctionLayout {
    let mut layout = single_call_layout(function_id, frame_size, roots);
    let span = layout.end_offset - layout.begin_offset;
    let delta = begin_offset - layout.begin_offset;
    layout.begin_offset = begin_offset;
    layout.end_offset = begin_offset + span;
    layout.safepoints[0].code_offset += begin_offset;
    for location in &mut layout.debug_record.locations {
        location.code_offset += delta;
    }
    layout
}

fn stack_map_derivation_seed() -> AotFunctionLayoutSeed {
    AotFunctionLayoutSeed {
        function_id: 7201,
        begin_offset: 0,
        end_offset: 48,
        unwind_record_id: 9201,
        unwind: unwind_record(9201),
        debug_record: debug_record(7201, 11201, 0, "tests/stack_map.ts", "stack_map_seed", 20),
        safepoints: vec![
            AotSafepointLayoutSeed {
                id: SafepointId::new(1),
                code_offset: 12,
                frame_size: 40,
                values: vec![
                    StackMapValueLocation {
                        value: ValueId::new(1),
                        location_kind: StackMapLocationKind::Register,
                        root_kind_override: None,
                        register_id: 5,
                        offset_or_index: 0,
                        flags: 0,
                    },
                    StackMapValueLocation {
                        value: ValueId::new(2),
                        location_kind: StackMapLocationKind::FrameBaseOffset,
                        root_kind_override: None,
                        register_id: 0,
                        offset_or_index: -24,
                        flags: 0,
                    },
                ],
            },
            AotSafepointLayoutSeed {
                id: SafepointId::new(2),
                code_offset: 28,
                frame_size: 40,
                values: vec![StackMapValueLocation {
                    value: ValueId::new(1),
                    location_kind: StackMapLocationKind::CfaOffset,
                    root_kind_override: Some(StackMapRootKind::FrameHandleValue),
                    register_id: 0,
                    offset_or_index: -8,
                    flags: 0,
                }],
            },
        ],
    }
}

fn lifted_environment_hir() -> HirFunction {
    let payload = ValueId::new(1);
    let loaded = ValueId::new(2);

    HirFunction {
        name: "lifted_environment".to_string(),
        entry: BlockId::new(0),
        environment: EnvironmentContract {
            lexical_shape_id: Some(12),
            direct_eval_visible: true,
            cross_vthread_shared: true,
            lifted_slots: vec![EnvironmentSlotId::new(0)],
        },
        blocks: vec![HirBlock::new(
            BlockId::new(0),
            vec![
                HirOperation::new(
                    Some(payload),
                    HirOperationKind::LoadArgument { index: 0 },
                    EffectBundle::default(),
                ),
                HirOperation::new(
                    None,
                    HirOperationKind::StoreEnvironmentSlot {
                        slot: EnvironmentSlotId::new(0),
                        value: payload,
                        edge_kind: HeapEdgeKind::TaggedValue,
                    },
                    EffectBundle::default().with_barrier(WriteBarrierPlan::PreAndPost),
                ),
                HirOperation::new(
                    Some(loaded),
                    HirOperationKind::LoadEnvironmentSlot {
                        slot: EnvironmentSlotId::new(0),
                    },
                    EffectBundle::default(),
                ),
            ],
            HirTerminator::new(
                HirTerminatorKind::Return {
                    value: Some(loaded),
                },
                EffectBundle::default(),
            ),
        )],
    }
}

fn sample_aot_function_layout() -> AotFunctionLayout {
    AotFunctionLayout {
        function_id: 7001,
        begin_offset: 0,
        end_offset: 96,
        unwind_record_id: 9001,
        unwind: unwind_record(9001),
        debug_record: debug_record(7001, 12001, 0, "tests/sample_aot.ts", "scheduler_tick", 30),
        safepoints: vec![
            AotSafepointLayout {
                id: SafepointId::new(1),
                code_offset: 12,
                frame_size: 48,
                roots: vec![
                    StackMapRootBinding {
                        value: ValueId::new(1),
                        location_kind: StackMapLocationKind::Register,
                        root_kind: StackMapRootKind::HeapObject,
                        register_id: 3,
                        offset_or_index: 0,
                        flags: 0,
                    },
                    StackMapRootBinding {
                        value: ValueId::new(2),
                        location_kind: StackMapLocationKind::CfaOffset,
                        root_kind: StackMapRootKind::TaggedValue,
                        register_id: 0,
                        offset_or_index: -16,
                        flags: 0,
                    },
                ],
            },
            AotSafepointLayout {
                id: SafepointId::new(2),
                code_offset: 36,
                frame_size: 48,
                roots: vec![StackMapRootBinding {
                    value: ValueId::new(3),
                    location_kind: StackMapLocationKind::FrameBaseOffset,
                    root_kind: StackMapRootKind::EnvironmentObject,
                    register_id: 0,
                    offset_or_index: -24,
                    flags: 0,
                }],
            },
            AotSafepointLayout {
                id: SafepointId::new(3),
                code_offset: 72,
                frame_size: 48,
                roots: vec![StackMapRootBinding {
                    value: ValueId::new(4),
                    location_kind: StackMapLocationKind::CfaOffset,
                    root_kind: StackMapRootKind::FrameHandleValue,
                    register_id: 0,
                    offset_or_index: -8,
                    flags: 0,
                }],
            },
        ],
    }
}

fn sample_jit_fragment_layout() -> AotFunctionLayout {
    AotFunctionLayout {
        function_id: 8801,
        begin_offset: 16,
        end_offset: 80,
        unwind_record_id: 9801,
        unwind: unwind_record(9801),
        debug_record: debug_record(8801, 15001, 16, "eval://fragment-8801", "jit_fragment", 40),
        safepoints: vec![AotSafepointLayout {
            id: SafepointId::new(1),
            code_offset: 24,
            frame_size: 32,
            roots: vec![StackMapRootBinding {
                value: ValueId::new(1),
                location_kind: StackMapLocationKind::Register,
                root_kind: StackMapRootKind::TaggedValue,
                register_id: 5,
                offset_or_index: 0,
                flags: 0,
            }],
        }],
    }
}

fn sample_jit_key(
    realm_id: u64,
    source_hash: u64,
    optimization_tier: JitOptimizationTier,
) -> JitSemanticKey {
    DynamicCodeRequest::direct_eval(
        realm_id,
        101,
        44,
        Some(9),
        source_hash,
        DirectEvalSite::new(format!("realm-{realm_id}"), 1, 1, 1),
    )
    .with_display_name(format!("eval@realm-{realm_id}#{source_hash:x}"))
    .semantic_key(optimization_tier)
}

fn sample_generated_module_key(
    realm_id: u64,
    source_hash: u64,
    loader_id: u64,
    loader_conditions_hash: u64,
    optimization_tier: JitOptimizationTier,
) -> JitSemanticKey {
    DynamicCodeRequest::generated_module(
        realm_id,
        202,
        Some(9),
        source_hash,
        loader_id,
        loader_conditions_hash,
        Some(format!("{source_hash:x}")),
    )
    .semantic_key(optimization_tier)
}

fn sample_indirect_eval_key(
    realm_id: u64,
    source_hash: u64,
    optimization_tier: JitOptimizationTier,
) -> JitSemanticKey {
    DynamicCodeRequest::indirect_eval(realm_id, 101, Some(9), source_hash, 1)
        .with_display_name(format!("indirect-eval@realm-{realm_id}#{source_hash:x}"))
        .semantic_key(optimization_tier)
}

fn sample_function_constructor_key(
    realm_id: u64,
    source_hash: u64,
    parameter_signature_hash: u64,
    optimization_tier: JitOptimizationTier,
) -> JitSemanticKey {
    DynamicCodeRequest::function_constructor(
        realm_id,
        101,
        Some(9),
        source_hash,
        parameter_signature_hash,
        1,
    )
    .with_display_name(format!("Function@realm-{realm_id}#{source_hash:x}"))
    .semantic_key(optimization_tier)
}

fn debug_record(
    function_id: u32,
    debug_record_id: u32,
    begin_offset: u32,
    source_name: impl Into<String>,
    function_name: impl Into<String>,
    first_line: u32,
) -> CodeDebugRecord {
    CodeDebugRecord {
        debug_record_id,
        function_id,
        function_name: function_name.into(),
        source_name: source_name.into(),
        owner_script_id: Some(function_id % 97),
        locations: vec![
            CodeDebugLocation::new(begin_offset, first_line, 1),
            CodeDebugLocation::new(begin_offset + 8, first_line + 1, 3),
            CodeDebugLocation::new(begin_offset + 16, first_line + 2, 5),
        ],
    }
}

fn unwind_record(unwind_record_id: u32) -> UnwindRecord {
    UnwindRecord {
        unwind_record_id,
        cfa_base_register: 5,
        cfa_offset: 16,
        return_address: UnwindValueRule::cfa_offset(-8),
        restored_registers: vec![UnwindRegisterRestore {
            register_id: 5,
            rule: UnwindValueRule::cfa_offset(-16),
        }],
    }
}

#[derive(Default)]
struct SyntheticLinkResolver<'a> {
    code_symbols: Option<&'a CodeSymbolRegistry>,
    runtime_symbols: Vec<(RuntimeSymbolTarget, usize)>,
    foreign_functions: Vec<(u32, usize)>,
    unwind_records: Vec<(u32, usize)>,
    debug_records: Vec<(u32, usize)>,
}

impl<'a> SyntheticLinkResolver<'a> {
    fn with_code_symbols(mut self, code_symbols: &'a CodeSymbolRegistry) -> Self {
        self.code_symbols = Some(code_symbols);
        self
    }

    fn with_runtime_symbol(mut self, symbol: RuntimeSymbolTarget, address: usize) -> Self {
        self.runtime_symbols.push((symbol, address));
        self
    }

    fn with_foreign_function(mut self, function_id: u32, address: usize) -> Self {
        self.foreign_functions.push((function_id, address));
        self
    }

    fn with_unwind_record(mut self, record_id: u32, address: usize) -> Self {
        self.unwind_records.push((record_id, address));
        self
    }

    fn with_debug_record(mut self, record_id: u32, address: usize) -> Self {
        self.debug_records.push((record_id, address));
        self
    }
}

impl CodeLinkResolver for SyntheticLinkResolver<'_> {
    fn resolve_aot_function_entry(&self, function_id: u32) -> Option<usize> {
        self.code_symbols
            .and_then(|symbols| symbols.resolve_aot_function_entry(function_id))
    }

    fn resolve_jit_fragment_entry(&self, fragment_id: u32) -> Option<usize> {
        self.code_symbols
            .and_then(|symbols| symbols.resolve_jit_fragment_entry(fragment_id))
    }

    fn resolve_runtime_symbol(&self, symbol: RuntimeSymbolTarget) -> Option<usize> {
        self.runtime_symbols
            .iter()
            .find_map(|(candidate, address)| (*candidate == symbol).then_some(*address))
    }

    fn resolve_foreign_function_entry(&self, function_id: u32) -> Option<usize> {
        self.foreign_functions
            .iter()
            .find_map(|(candidate, address)| (*candidate == function_id).then_some(*address))
    }

    fn resolve_unwind_record(&self, record_id: u32) -> Option<usize> {
        self.unwind_records
            .iter()
            .find_map(|(candidate, address)| (*candidate == record_id).then_some(*address))
    }

    fn resolve_debug_record(&self, record_id: u32) -> Option<usize> {
        self.debug_records
            .iter()
            .find_map(|(candidate, address)| (*candidate == record_id).then_some(*address))
    }
}

fn install_cached_fragment(
    cache: &JitCodeCache,
    key: JitSemanticKey,
    image_id: u64,
    fragment_id: u32,
) -> JitCodeHandle {
    try_install_cached_fragment(cache, key, image_id, fragment_id)
        .expect("fragment should install into the JIT cache")
}

fn try_install_cached_fragment(
    cache: &JitCodeCache,
    key: JitSemanticKey,
    image_id: u64,
    fragment_id: u32,
) -> Result<JitCodeHandle, ts4::compiler::BackendPlanError> {
    let lowered = lower_mir_to_lir(&managed_direct_function()).expect("lowering should succeed");
    let layout = sample_jit_fragment_layout();
    let fill = 0xC0 | u8::try_from(fragment_id & 0x0f).expect("fragment id nibble fits into u8");
    cache.install_fragment(
        key,
        image_id,
        fragment_id,
        MachineCodeSection::with_alignment(vec![fill; 96], 32)
            .expect("section alignment should validate"),
        AotImageFunction {
            function: &lowered,
            layout: &layout,
        },
    )
}

fn dynamic_code_origin(
    kind: DynamicCodeKind,
    realm_id: u64,
    source_hash: u64,
) -> GeneratedSourceOrigin {
    match kind {
        DynamicCodeKind::DirectEval => DynamicCodeRequest::direct_eval(
            realm_id,
            101,
            44,
            Some(9),
            source_hash,
            DirectEvalSite::new(format!("realm-{realm_id}"), 1, 1, 1),
        )
        .with_display_name(format!("eval@realm-{realm_id}#{source_hash:x}"))
        .origin(),
        DynamicCodeKind::IndirectEval => {
            DynamicCodeRequest::indirect_eval(realm_id, 101, Some(9), source_hash, 1)
                .with_display_name(format!("indirect-eval@realm-{realm_id}#{source_hash:x}"))
                .origin()
        }
        DynamicCodeKind::FunctionConstructor => {
            DynamicCodeRequest::function_constructor(realm_id, 101, Some(9), source_hash, 0xCAFE, 1)
                .with_display_name(format!("Function@realm-{realm_id}#{source_hash:x}"))
                .origin()
        }
        DynamicCodeKind::GeneratedModule => DynamicCodeRequest::generated_module(
            realm_id,
            202,
            Some(9),
            source_hash,
            1,
            1,
            Some(format!("{source_hash:x}")),
        )
        .origin(),
    }
}

fn single_indirect_managed_call_function(
    name: &str,
    callee: ValueId,
    payload: ValueId,
    result: ValueId,
) -> MirFunction {
    MirFunction {
        name: name.to_string(),
        entry: BlockId::new(0),
        environment: EnvironmentContract::default(),
        blocks: vec![MirBlock::new(
            BlockId::new(0),
            vec![
                MirInstruction::new(
                    Some(callee),
                    MirInstructionKind::LoadArgument { index: 0 },
                    EffectBundle::default(),
                ),
                MirInstruction::new(
                    Some(payload),
                    MirInstructionKind::LoadArgument { index: 1 },
                    EffectBundle::default(),
                ),
                MirInstruction::new(
                    Some(result),
                    MirInstructionKind::Call {
                        target: CallTarget::Indirect(callee),
                        abi: CallAbi::Managed,
                        args: vec![payload],
                        host_wait: None,
                    },
                    EffectBundle::default().with_safepoint(SafepointBehavior::Call),
                ),
            ],
            MirTerminator::new(
                MirTerminatorKind::Return {
                    value: Some(result),
                },
                EffectBundle::default(),
            ),
        )],
    }
}

fn call_target_span(
    source: &SourceText,
    checked: &ts4::frontend::CheckedSource,
    text: &str,
) -> TextSpan {
    checked
        .call_target_evidence
        .iter()
        .find(|fact| source.text_for_span(fact.span).map(str::trim) == Some(text))
        .map(|fact| fact.span)
        .unwrap_or_else(|| panic!("missing call-target evidence for {text}"))
}

fn read_u64_le(bytes: &[u8], offset: usize) -> u64 {
    let mut encoded = [0u8; 8];
    encoded.copy_from_slice(&bytes[offset..offset + 8]);
    u64::from_le_bytes(encoded)
}

fn read_i32_le(bytes: &[u8], offset: usize) -> i32 {
    let mut encoded = [0u8; 4];
    encoded.copy_from_slice(&bytes[offset..offset + 4]);
    i32::from_le_bytes(encoded)
}

fn closure_hir() -> HirFunction {
    let realm = ValueId::new(1);
    let home_object = ValueId::new(2);
    let closure = ValueId::new(3);

    HirFunction {
        name: "make_closure".to_string(),
        entry: BlockId::new(0),
        environment: EnvironmentContract {
            lexical_shape_id: Some(71),
            direct_eval_visible: false,
            cross_vthread_shared: false,
            lifted_slots: vec![],
        },
        blocks: vec![HirBlock::new(
            BlockId::new(0),
            vec![
                HirOperation::new(
                    Some(realm),
                    HirOperationKind::LoadArgument { index: 0 },
                    EffectBundle::default(),
                ),
                HirOperation::new(
                    Some(home_object),
                    HirOperationKind::LoadArgument { index: 1 },
                    EffectBundle::default(),
                ),
                HirOperation::new(
                    Some(closure),
                    HirOperationKind::CreateClosure {
                        site: AllocationSiteId::new(19),
                        metadata: CallableMetadataId::new(41),
                        environment: ClosureEnvironmentSource::Current,
                        realm,
                        home_object: Some(home_object),
                    },
                    EffectBundle::default()
                        .with_allocation(AllocationBehavior::Nursery)
                        .with_safepoint(SafepointBehavior::AllocationSlowPath),
                ),
            ],
            HirTerminator::new(
                HirTerminatorKind::Return {
                    value: Some(closure),
                },
                EffectBundle::default(),
            ),
        )],
    }
}

fn async_await_hir() -> HirFunction {
    let realm = ValueId::new(1);
    let receiver = ValueId::new(2);
    let awaited = ValueId::new(3);
    let promise = ValueId::new(4);
    let activation = ValueId::new(5);

    HirFunction {
        name: "await_once".to_string(),
        entry: BlockId::new(0),
        environment: EnvironmentContract {
            lexical_shape_id: Some(81),
            direct_eval_visible: false,
            cross_vthread_shared: false,
            lifted_slots: vec![],
        },
        blocks: vec![HirBlock::new(
            BlockId::new(0),
            vec![
                HirOperation::new(
                    Some(realm),
                    HirOperationKind::LoadArgument { index: 0 },
                    EffectBundle::default(),
                ),
                HirOperation::new(
                    Some(receiver),
                    HirOperationKind::LoadArgument { index: 1 },
                    EffectBundle::default(),
                ),
                HirOperation::new(
                    Some(awaited),
                    HirOperationKind::LoadArgument { index: 2 },
                    EffectBundle::default(),
                ),
                HirOperation::new(
                    Some(promise),
                    HirOperationKind::Allocate {
                        site: AllocationSiteId::new(30),
                        family: AllocationFamily::Promise,
                    },
                    EffectBundle::default()
                        .with_allocation(AllocationBehavior::Nursery)
                        .with_safepoint(SafepointBehavior::AllocationSlowPath),
                ),
                HirOperation::new(
                    Some(activation),
                    HirOperationKind::CreateAsyncActivation {
                        site: AllocationSiteId::new(31),
                        metadata: CallableMetadataId::new(52),
                        environment: ClosureEnvironmentSource::Current,
                        result_promise: promise,
                        realm,
                        receiver,
                        initial_resume_point: 0,
                    },
                    EffectBundle::default()
                        .with_allocation(AllocationBehavior::Nursery)
                        .with_safepoint(SafepointBehavior::AllocationSlowPath),
                ),
                HirOperation::new(
                    None,
                    HirOperationKind::Await {
                        activation,
                        awaited,
                        resume_point: 1,
                    },
                    EffectBundle::default()
                        .with_allocation(AllocationBehavior::Nursery)
                        .with_safepoint(SafepointBehavior::Call),
                ),
            ],
            HirTerminator::new(
                HirTerminatorKind::Return {
                    value: Some(promise),
                },
                EffectBundle::default(),
            ),
        )],
    }
}

#[test]
fn effect_summary_tracks_gc_sensitive_operations() {
    let summary = sample_function().effect_summary();
    assert!(summary.allocates);
    assert!(summary.requires_write_barrier);
    assert!(summary.contains_safepoint);
    assert!(!summary.may_throw);
}

#[test]
fn verifier_rejects_lifted_environment_slot_outside_contract() {
    let mut function = lifted_environment_hir();
    function.environment.lifted_slots.clear();
    let error = verify_hir_function(&function)
        .expect_err("verifier should reject lifted environment slots missing from the contract");
    assert!(error.to_string().contains(
        "references lifted environment slot 0 outside the function environment contract"
    ));
}

#[test]
fn hir_lowering_materializes_entry_environment_and_rewrites_lifted_slots() {
    let lowered = lower_hir_to_mir(&lifted_environment_hir())
        .expect("HIR lowering should synthesize an entry environment");
    let entry = &lowered.blocks[0];
    assert!(matches!(
        entry.instructions[0].kind,
        MirInstructionKind::MaterializeEnvironment { shape_id: 12 }
    ));
    assert_eq!(entry.instructions[0].result, Some(ValueId::new(3)));
    assert!(matches!(
        entry.instructions[2].kind,
        MirInstructionKind::StoreLocation {
            base,
            location: MemoryLocation::EnvironmentSlot(slot),
            value,
            edge_kind: HeapEdgeKind::TaggedValue,
        } if base == ValueId::new(3) && slot == EnvironmentSlotId::new(0) && value == ValueId::new(1)
    ));
    assert!(matches!(
        entry.instructions[3].kind,
        MirInstructionKind::LoadLocation {
            base,
            location: MemoryLocation::EnvironmentSlot(slot),
        } if base == ValueId::new(3) && slot == EnvironmentSlotId::new(0)
    ));
}

#[test]
fn hir_lowering_reuses_explicit_entry_materialization() {
    let payload = ValueId::new(1);
    let environment = ValueId::new(9);
    let loaded = ValueId::new(10);
    let function = HirFunction {
        name: "explicit_environment".to_string(),
        entry: BlockId::new(0),
        environment: EnvironmentContract {
            lexical_shape_id: Some(99),
            direct_eval_visible: false,
            cross_vthread_shared: true,
            lifted_slots: vec![EnvironmentSlotId::new(1)],
        },
        blocks: vec![HirBlock::new(
            BlockId::new(0),
            vec![
                HirOperation::new(
                    Some(environment),
                    HirOperationKind::MaterializeEnvironment { shape_id: 99 },
                    EffectBundle::default(),
                ),
                HirOperation::new(
                    Some(payload),
                    HirOperationKind::LoadArgument { index: 0 },
                    EffectBundle::default(),
                ),
                HirOperation::new(
                    None,
                    HirOperationKind::StoreEnvironmentSlot {
                        slot: EnvironmentSlotId::new(1),
                        value: payload,
                        edge_kind: HeapEdgeKind::TaggedValue,
                    },
                    EffectBundle::default().with_barrier(WriteBarrierPlan::Post),
                ),
                HirOperation::new(
                    Some(loaded),
                    HirOperationKind::LoadEnvironmentSlot {
                        slot: EnvironmentSlotId::new(1),
                    },
                    EffectBundle::default(),
                ),
            ],
            HirTerminator::new(
                HirTerminatorKind::Return {
                    value: Some(loaded),
                },
                EffectBundle::default(),
            ),
        )],
    };

    let lowered =
        lower_hir_to_mir(&function).expect("HIR lowering should reuse the explicit environment");
    let entry = &lowered.blocks[0];
    assert_eq!(entry.instructions.len(), 4);
    assert!(matches!(
        entry.instructions[0].kind,
        MirInstructionKind::MaterializeEnvironment { shape_id: 99 }
    ));
    assert_eq!(entry.instructions[0].result, Some(environment));
    assert!(matches!(
        entry.instructions[2].kind,
        MirInstructionKind::StoreLocation {
            base,
            location: MemoryLocation::EnvironmentSlot(slot),
            value,
            edge_kind: HeapEdgeKind::TaggedValue,
        } if base == environment && slot == EnvironmentSlotId::new(1) && value == payload
    ));
    assert!(matches!(
        entry.instructions[3].kind,
        MirInstructionKind::LoadLocation {
            base,
            location: MemoryLocation::EnvironmentSlot(slot),
        } if base == environment && slot == EnvironmentSlotId::new(1)
    ));
}

#[test]
fn hir_lowering_preserves_debug_sites() {
    let payload = ValueId::new(1);
    let function = HirFunction {
        name: "debug_lowering".to_string(),
        entry: BlockId::new(0),
        environment: EnvironmentContract::default(),
        blocks: vec![HirBlock::new(
            BlockId::new(0),
            vec![
                HirOperation::new(
                    Some(payload),
                    HirOperationKind::LoadArgument { index: 0 },
                    EffectBundle::default(),
                )
                .with_debug_site(debug_site("debug_lowering", 5101, 4, 7)),
            ],
            HirTerminator::new(
                HirTerminatorKind::Return {
                    value: Some(payload),
                },
                EffectBundle::default(),
            )
            .with_debug_site(debug_site("debug_lowering", 5101, 5, 3)),
        )],
    };

    let lowered = lower_hir_to_mir(&function).expect("HIR lowering should preserve debug sites");
    assert_eq!(
        lowered.blocks[0].instructions[0].debug_site,
        Some(debug_site("debug_lowering", 5101, 4, 7))
    );
    assert_eq!(
        lowered.blocks[0].terminator.debug_site,
        Some(debug_site("debug_lowering", 5101, 5, 3))
    );
}

#[test]
fn hir_lowering_rewrites_current_environment_closure_capture() {
    let lowered =
        lower_hir_to_mir(&closure_hir()).expect("HIR lowering should rewrite closure capture");
    let entry = &lowered.blocks[0];
    assert!(matches!(
        entry.instructions[0].kind,
        MirInstructionKind::MaterializeEnvironment { shape_id: 71 }
    ));
    assert_eq!(entry.instructions[0].result, Some(ValueId::new(4)));
    assert!(matches!(
        entry.instructions[3].kind,
        MirInstructionKind::CreateClosure {
            site,
            metadata,
            environment: Some(environment),
            realm,
            home_object: Some(home_object),
        } if site == AllocationSiteId::new(19)
            && metadata == CallableMetadataId::new(41)
            && environment == ValueId::new(4)
            && realm == ValueId::new(1)
            && home_object == ValueId::new(2)
    ));
}

#[test]
fn mir_lowering_expands_closure_creation_into_callable_allocation_and_init() {
    let lowered =
        lower_mir_to_lir(&lower_hir_to_mir(&closure_hir()).expect("HIR lowering should succeed"))
            .expect("MIR lowering should expand closure creation");
    let entry = &lowered.blocks[0];
    assert!(matches!(
        entry.instructions[0],
        LirInstruction::MaterializeEnvironment {
            result,
            shape_id: 71,
        } if result == ValueId::new(4)
    ));
    assert!(matches!(
        entry.instructions[3],
        LirInstruction::Allocate {
            result,
            site,
            family: AllocationFamily::Callable,
        } if result == ValueId::new(3) && site == AllocationSiteId::new(19)
    ));
    assert!(matches!(
        entry.instructions[4],
        LirInstruction::Safepoint(ref safepoint)
            if safepoint.id == SafepointId::new(1)
                && safepoint.kind == SafepointBehavior::AllocationSlowPath
    ));
    assert!(matches!(
        entry.instructions[5],
        LirInstruction::InitializeClosure {
            closure,
            metadata,
            environment,
            realm,
            home_object,
            ..
        } if closure == ValueId::new(3)
            && metadata == CallableMetadataId::new(41)
            && environment == Some(ValueId::new(4))
            && realm == ValueId::new(1)
            && home_object == Some(ValueId::new(2))
    ));
}

#[test]
fn closure_init_lowering_preserves_callable_metadata_and_capture_operands() {
    let lowered =
        lower_mir_to_lir(&lower_hir_to_mir(&closure_hir()).expect("HIR lowering should succeed"))
            .expect("MIR lowering should expand closure creation");
    let plans = plan_closure_inits(&lowered).expect("planning should succeed");
    assert_eq!(plans.len(), 1);
    assert_eq!(
        plans[0].entrypoint,
        ClosureInitEntrypoint::InitializeOrdinaryClosure
    );
    assert_eq!(plans[0].metadata, CallableMetadataId::new(41));
    assert_eq!(plans[0].environment, Some(ValueId::new(4)));
    assert_eq!(plans[0].realm, ValueId::new(1));
    assert_eq!(plans[0].home_object, Some(ValueId::new(2)));

    let lowered_inits = lower_closure_inits(&lowered).expect("lowering should succeed");
    assert_eq!(lowered_inits.len(), 1);
    assert_eq!(
        lowered_inits[0].entry_helper_symbol(),
        "ts4::runtime::callable::initialize_ordinary_closure"
    );
    assert_eq!(lowered_inits[0].closure, ValueId::new(3));
}

#[test]
fn verifier_rejects_await_without_call_safepoint_metadata() {
    let mut function = async_await_hir();
    function.blocks[0].operations[5].effects.safepoint = SafepointBehavior::ExplicitPoll;
    let error = verify_hir_function(&function)
        .expect_err("verifier should reject await without Call safepoint metadata");
    assert!(
        error
            .to_string()
            .contains("await must carry Call safepoint metadata")
    );
}

#[test]
fn hir_lowering_rewrites_current_environment_async_activation() {
    let lowered = lower_hir_to_mir(&async_await_hir())
        .expect("HIR lowering should rewrite async activation environment capture");
    let entry = &lowered.blocks[0];
    assert!(matches!(
        entry.instructions[0].kind,
        MirInstructionKind::MaterializeEnvironment { shape_id: 81 }
    ));
    assert_eq!(entry.instructions[0].result, Some(ValueId::new(6)));
    assert!(matches!(
        entry.instructions[5].kind,
        MirInstructionKind::CreateAsyncActivation {
            site,
            metadata,
            environment: Some(environment),
            result_promise,
            realm,
            receiver,
            initial_resume_point: 0,
        } if site == AllocationSiteId::new(31)
            && metadata == CallableMetadataId::new(52)
            && environment == ValueId::new(6)
            && result_promise == ValueId::new(4)
            && realm == ValueId::new(1)
            && receiver == ValueId::new(2)
    ));
    assert!(matches!(
        entry.instructions[6].kind,
        MirInstructionKind::Await {
            activation,
            awaited,
            resume_point: 1,
        } if activation == ValueId::new(5) && awaited == ValueId::new(3)
    ));
}

#[test]
fn mir_lowering_expands_async_activation_and_await() {
    let lowered = lower_mir_to_lir(
        &lower_hir_to_mir(&async_await_hir()).expect("HIR lowering should succeed"),
    )
    .expect("MIR lowering should expand async activation creation and await");
    let entry = &lowered.blocks[0];
    assert!(matches!(
        entry.instructions[4],
        LirInstruction::Allocate {
            result,
            site,
            family: AllocationFamily::Promise,
        } if result == ValueId::new(4) && site == AllocationSiteId::new(30)
    ));
    assert!(matches!(
        entry.instructions[5],
        LirInstruction::Safepoint(ref safepoint)
            if safepoint.id == SafepointId::new(1)
                && safepoint.kind == SafepointBehavior::AllocationSlowPath
    ));
    assert!(matches!(
        entry.instructions[6],
        LirInstruction::Allocate {
            result,
            site,
            family: AllocationFamily::AsyncActivation,
        } if result == ValueId::new(5) && site == AllocationSiteId::new(31)
    ));
    assert!(matches!(
        entry.instructions[7],
        LirInstruction::Safepoint(ref safepoint)
            if safepoint.id == SafepointId::new(2)
                && safepoint.kind == SafepointBehavior::AllocationSlowPath
    ));
    assert!(matches!(
        entry.instructions[8],
        LirInstruction::InitializeAsyncActivation {
            activation,
            metadata,
            environment,
            result_promise,
            realm,
            receiver,
            initial_resume_point: 0,
            ..
        } if activation == ValueId::new(5)
            && metadata == CallableMetadataId::new(52)
            && environment == Some(ValueId::new(6))
            && result_promise == ValueId::new(4)
            && realm == ValueId::new(1)
            && receiver == ValueId::new(2)
    ));
    assert!(matches!(
        &entry.instructions[9],
        LirInstruction::Await {
            activation,
            awaited,
            resume_point: 1,
            allocation: AllocationBehavior::Nursery,
            gc_point,
            ..
        } if *activation == ValueId::new(5)
            && *awaited == ValueId::new(3)
            && gc_point.id == SafepointId::new(3)
            && gc_point.kind == SafepointBehavior::Call
    ));
}

#[test]
fn async_await_safepoints_derive_activation_promise_and_await_roots() {
    let lowered = lower_mir_to_lir(
        &lower_hir_to_mir(&async_await_hir()).expect("HIR lowering should succeed"),
    )
    .expect("MIR lowering should expand async activation creation and await");
    let layout = derive_aot_function_layout(
        &lowered,
        &AotFunctionLayoutSeed {
            function_id: 7302,
            begin_offset: 0,
            end_offset: 64,
            unwind_record_id: 9302,
            unwind: unwind_record(9302),
            debug_record: debug_record(7302, 12302, 0, "tests/async.ts", "await_once", 60),
            safepoints: vec![
                AotSafepointLayoutSeed {
                    id: SafepointId::new(1),
                    code_offset: 12,
                    frame_size: 64,
                    values: vec![
                        StackMapValueLocation {
                            value: ValueId::new(1),
                            location_kind: StackMapLocationKind::Register,
                            root_kind_override: None,
                            register_id: 5,
                            offset_or_index: 0,
                            flags: 0,
                        },
                        StackMapValueLocation {
                            value: ValueId::new(2),
                            location_kind: StackMapLocationKind::CfaOffset,
                            root_kind_override: None,
                            register_id: 0,
                            offset_or_index: -8,
                            flags: 0,
                        },
                        StackMapValueLocation {
                            value: ValueId::new(3),
                            location_kind: StackMapLocationKind::CfaOffset,
                            root_kind_override: None,
                            register_id: 0,
                            offset_or_index: -16,
                            flags: 0,
                        },
                        StackMapValueLocation {
                            value: ValueId::new(4),
                            location_kind: StackMapLocationKind::CfaOffset,
                            root_kind_override: None,
                            register_id: 0,
                            offset_or_index: -24,
                            flags: 0,
                        },
                        StackMapValueLocation {
                            value: ValueId::new(6),
                            location_kind: StackMapLocationKind::FrameBaseOffset,
                            root_kind_override: None,
                            register_id: 0,
                            offset_or_index: -32,
                            flags: 0,
                        },
                    ],
                },
                AotSafepointLayoutSeed {
                    id: SafepointId::new(2),
                    code_offset: 24,
                    frame_size: 64,
                    values: vec![
                        StackMapValueLocation {
                            value: ValueId::new(1),
                            location_kind: StackMapLocationKind::Register,
                            root_kind_override: None,
                            register_id: 5,
                            offset_or_index: 0,
                            flags: 0,
                        },
                        StackMapValueLocation {
                            value: ValueId::new(2),
                            location_kind: StackMapLocationKind::Register,
                            root_kind_override: None,
                            register_id: 6,
                            offset_or_index: 0,
                            flags: 0,
                        },
                        StackMapValueLocation {
                            value: ValueId::new(3),
                            location_kind: StackMapLocationKind::CfaOffset,
                            root_kind_override: None,
                            register_id: 0,
                            offset_or_index: -8,
                            flags: 0,
                        },
                        StackMapValueLocation {
                            value: ValueId::new(4),
                            location_kind: StackMapLocationKind::CfaOffset,
                            root_kind_override: None,
                            register_id: 0,
                            offset_or_index: -16,
                            flags: 0,
                        },
                        StackMapValueLocation {
                            value: ValueId::new(5),
                            location_kind: StackMapLocationKind::CfaOffset,
                            root_kind_override: None,
                            register_id: 0,
                            offset_or_index: -24,
                            flags: 0,
                        },
                        StackMapValueLocation {
                            value: ValueId::new(6),
                            location_kind: StackMapLocationKind::FrameBaseOffset,
                            root_kind_override: None,
                            register_id: 0,
                            offset_or_index: -32,
                            flags: 0,
                        },
                    ],
                },
                AotSafepointLayoutSeed {
                    id: SafepointId::new(3),
                    code_offset: 40,
                    frame_size: 64,
                    values: vec![
                        StackMapValueLocation {
                            value: ValueId::new(3),
                            location_kind: StackMapLocationKind::Register,
                            root_kind_override: None,
                            register_id: 7,
                            offset_or_index: 0,
                            flags: 0,
                        },
                        StackMapValueLocation {
                            value: ValueId::new(4),
                            location_kind: StackMapLocationKind::CfaOffset,
                            root_kind_override: None,
                            register_id: 0,
                            offset_or_index: -8,
                            flags: 0,
                        },
                        StackMapValueLocation {
                            value: ValueId::new(5),
                            location_kind: StackMapLocationKind::FrameBaseOffset,
                            root_kind_override: None,
                            register_id: 0,
                            offset_or_index: -24,
                            flags: 0,
                        },
                    ],
                },
            ],
        },
    )
    .expect("layout derivation should succeed");
    assert_eq!(layout.safepoints.len(), 3);
    assert_eq!(
        layout.safepoints[2].roots,
        vec![
            StackMapRootBinding {
                value: ValueId::new(3),
                location_kind: StackMapLocationKind::Register,
                root_kind: StackMapRootKind::TaggedValue,
                register_id: 7,
                offset_or_index: 0,
                flags: 0,
            },
            StackMapRootBinding {
                value: ValueId::new(4),
                location_kind: StackMapLocationKind::CfaOffset,
                root_kind: StackMapRootKind::HeapObject,
                register_id: 0,
                offset_or_index: -8,
                flags: 0,
            },
            StackMapRootBinding {
                value: ValueId::new(5),
                location_kind: StackMapLocationKind::FrameBaseOffset,
                root_kind: StackMapRootKind::HeapObject,
                register_id: 0,
                offset_or_index: -24,
                flags: 0,
            },
        ]
    );
}

fn async_resume_split_body() -> MirFunction {
    let activation = ValueId::new(1);
    let awaited = ValueId::new(2);
    let resumed = ValueId::new(3);
    let one = ValueId::new(4);
    let result = ValueId::new(5);

    MirFunction {
        name: "resume_split_body".to_string(),
        entry: BlockId::new(0),
        environment: EnvironmentContract::default(),
        blocks: vec![
            MirBlock::new(
                BlockId::new(0),
                vec![
                    MirInstruction::new(
                        Some(activation),
                        MirInstructionKind::LoadArgument { index: 0 },
                        EffectBundle::default(),
                    ),
                    MirInstruction::new(
                        Some(awaited),
                        MirInstructionKind::LoadLocation {
                            base: activation,
                            location: MemoryLocation::Field(FieldId::new(0)),
                        },
                        EffectBundle::default(),
                    ),
                    MirInstruction::new(
                        None,
                        MirInstructionKind::Await {
                            activation,
                            awaited,
                            resume_point: 1,
                        },
                        EffectBundle::default()
                            .with_allocation(AllocationBehavior::Nursery)
                            .with_safepoint(SafepointBehavior::Call),
                    ),
                ],
                MirTerminator::new(
                    MirTerminatorKind::Jump {
                        target: BlockId::new(1),
                        is_loop_backedge: false,
                    },
                    EffectBundle::default(),
                ),
            ),
            MirBlock::new(
                BlockId::new(1),
                vec![
                    MirInstruction::new(
                        Some(resumed),
                        MirInstructionKind::LoadArgument { index: 3 },
                        EffectBundle::default(),
                    ),
                    MirInstruction::new(
                        Some(one),
                        MirInstructionKind::ConstantI32(1),
                        EffectBundle::default(),
                    ),
                    MirInstruction::new(
                        Some(result),
                        MirInstructionKind::BinaryI32 {
                            op: I32BinaryOp::Add,
                            lhs: resumed,
                            rhs: one,
                        },
                        EffectBundle::default(),
                    ),
                ],
                MirTerminator::new(
                    MirTerminatorKind::Return {
                        value: Some(result),
                    },
                    EffectBundle::default(),
                ),
            ),
        ],
    }
}

fn async_resume_split_mixed_entry_body() -> MirFunction {
    let activation = ValueId::new(1);
    let condition = ValueId::new(2);
    let awaited = ValueId::new(3);
    let one = ValueId::new(4);
    let result = ValueId::new(5);

    MirFunction {
        name: "resume_split_mixed_entry".to_string(),
        entry: BlockId::new(0),
        environment: EnvironmentContract::default(),
        blocks: vec![
            MirBlock::new(
                BlockId::new(0),
                vec![
                    MirInstruction::new(
                        Some(activation),
                        MirInstructionKind::LoadArgument { index: 0 },
                        EffectBundle::default(),
                    ),
                    MirInstruction::new(
                        Some(condition),
                        MirInstructionKind::LoadArgument { index: 1 },
                        EffectBundle::default(),
                    ),
                ],
                MirTerminator::new(
                    MirTerminatorKind::Branch {
                        condition,
                        then_target: BlockId::new(1),
                        else_target: BlockId::new(2),
                    },
                    EffectBundle::default(),
                ),
            ),
            MirBlock::new(
                BlockId::new(1),
                vec![
                    MirInstruction::new(
                        Some(awaited),
                        MirInstructionKind::LoadLocation {
                            base: activation,
                            location: MemoryLocation::Field(FieldId::new(0)),
                        },
                        EffectBundle::default(),
                    ),
                    MirInstruction::new(
                        None,
                        MirInstructionKind::Await {
                            activation,
                            awaited,
                            resume_point: 1,
                        },
                        EffectBundle::default()
                            .with_allocation(AllocationBehavior::Nursery)
                            .with_safepoint(SafepointBehavior::Call),
                    ),
                ],
                MirTerminator::new(
                    MirTerminatorKind::Jump {
                        target: BlockId::new(3),
                        is_loop_backedge: false,
                    },
                    EffectBundle::default(),
                ),
            ),
            MirBlock::new(
                BlockId::new(2),
                Vec::new(),
                MirTerminator::new(
                    MirTerminatorKind::Jump {
                        target: BlockId::new(3),
                        is_loop_backedge: false,
                    },
                    EffectBundle::default(),
                ),
            ),
            MirBlock::new(
                BlockId::new(3),
                vec![
                    MirInstruction::new(
                        Some(one),
                        MirInstructionKind::ConstantI32(1),
                        EffectBundle::default(),
                    ),
                    MirInstruction::new(
                        Some(result),
                        MirInstructionKind::BinaryI32 {
                            op: I32BinaryOp::Add,
                            lhs: condition,
                            rhs: one,
                        },
                        EffectBundle::default(),
                    ),
                ],
                MirTerminator::new(
                    MirTerminatorKind::Return {
                        value: Some(result),
                    },
                    EffectBundle::default(),
                ),
            ),
        ],
    }
}

fn async_resume_split_sibling_overlap_body() -> MirFunction {
    let activation = ValueId::new(1);
    let condition = ValueId::new(2);
    let awaited_then = ValueId::new(3);
    let awaited_else = ValueId::new(4);
    let one = ValueId::new(5);
    let result = ValueId::new(6);

    MirFunction {
        name: "resume_split_sibling_overlap".to_string(),
        entry: BlockId::new(0),
        environment: EnvironmentContract::default(),
        blocks: vec![
            MirBlock::new(
                BlockId::new(0),
                vec![
                    MirInstruction::new(
                        Some(activation),
                        MirInstructionKind::LoadArgument { index: 0 },
                        EffectBundle::default(),
                    ),
                    MirInstruction::new(
                        Some(condition),
                        MirInstructionKind::LoadArgument { index: 1 },
                        EffectBundle::default(),
                    ),
                ],
                MirTerminator::new(
                    MirTerminatorKind::Branch {
                        condition,
                        then_target: BlockId::new(1),
                        else_target: BlockId::new(2),
                    },
                    EffectBundle::default(),
                ),
            ),
            MirBlock::new(
                BlockId::new(1),
                vec![
                    MirInstruction::new(
                        Some(awaited_then),
                        MirInstructionKind::LoadLocation {
                            base: activation,
                            location: MemoryLocation::Field(FieldId::new(0)),
                        },
                        EffectBundle::default(),
                    ),
                    MirInstruction::new(
                        None,
                        MirInstructionKind::Await {
                            activation,
                            awaited: awaited_then,
                            resume_point: 1,
                        },
                        EffectBundle::default()
                            .with_allocation(AllocationBehavior::Nursery)
                            .with_safepoint(SafepointBehavior::Call),
                    ),
                ],
                MirTerminator::new(
                    MirTerminatorKind::Jump {
                        target: BlockId::new(3),
                        is_loop_backedge: false,
                    },
                    EffectBundle::default(),
                ),
            ),
            MirBlock::new(
                BlockId::new(2),
                vec![
                    MirInstruction::new(
                        Some(awaited_else),
                        MirInstructionKind::LoadLocation {
                            base: activation,
                            location: MemoryLocation::Field(FieldId::new(0)),
                        },
                        EffectBundle::default(),
                    ),
                    MirInstruction::new(
                        None,
                        MirInstructionKind::Await {
                            activation,
                            awaited: awaited_else,
                            resume_point: 2,
                        },
                        EffectBundle::default()
                            .with_allocation(AllocationBehavior::Nursery)
                            .with_safepoint(SafepointBehavior::Call),
                    ),
                ],
                MirTerminator::new(
                    MirTerminatorKind::Jump {
                        target: BlockId::new(3),
                        is_loop_backedge: false,
                    },
                    EffectBundle::default(),
                ),
            ),
            MirBlock::new(
                BlockId::new(3),
                vec![
                    MirInstruction::new(
                        Some(one),
                        MirInstructionKind::ConstantI32(1),
                        EffectBundle::default(),
                    ),
                    MirInstruction::new(
                        Some(result),
                        MirInstructionKind::BinaryI32 {
                            op: I32BinaryOp::Add,
                            lhs: condition,
                            rhs: one,
                        },
                        EffectBundle::default(),
                    ),
                ],
                MirTerminator::new(
                    MirTerminatorKind::Return {
                        value: Some(result),
                    },
                    EffectBundle::default(),
                ),
            ),
        ],
    }
}

fn async_resume_split_multi_root_body() -> MirFunction {
    let activation = ValueId::new(1);
    let entry_condition = ValueId::new(2);
    let resumed_branch_condition = ValueId::new(3);
    let awaited = ValueId::new(4);
    let then_value = ValueId::new(5);
    let else_value = ValueId::new(6);
    let direct_branch_condition = ValueId::new(7);

    MirFunction {
        name: "resume_split_multi_root".to_string(),
        entry: BlockId::new(0),
        environment: EnvironmentContract::default(),
        blocks: vec![
            MirBlock::new(
                BlockId::new(0),
                vec![
                    MirInstruction::new(
                        Some(activation),
                        MirInstructionKind::LoadArgument { index: 0 },
                        EffectBundle::default(),
                    ),
                    MirInstruction::new(
                        Some(entry_condition),
                        MirInstructionKind::LoadArgument { index: 1 },
                        EffectBundle::default(),
                    ),
                ],
                MirTerminator::new(
                    MirTerminatorKind::Branch {
                        condition: entry_condition,
                        then_target: BlockId::new(1),
                        else_target: BlockId::new(2),
                    },
                    EffectBundle::default(),
                ),
            ),
            MirBlock::new(
                BlockId::new(1),
                vec![
                    MirInstruction::new(
                        Some(awaited),
                        MirInstructionKind::LoadLocation {
                            base: activation,
                            location: MemoryLocation::Field(FieldId::new(0)),
                        },
                        EffectBundle::default(),
                    ),
                    MirInstruction::new(
                        None,
                        MirInstructionKind::Await {
                            activation,
                            awaited,
                            resume_point: 1,
                        },
                        EffectBundle::default()
                            .with_allocation(AllocationBehavior::Nursery)
                            .with_safepoint(SafepointBehavior::Call),
                    ),
                ],
                MirTerminator::new(
                    MirTerminatorKind::Jump {
                        target: BlockId::new(3),
                        is_loop_backedge: false,
                    },
                    EffectBundle::default(),
                ),
            ),
            MirBlock::new(
                BlockId::new(2),
                vec![MirInstruction::new(
                    Some(direct_branch_condition),
                    MirInstructionKind::LoadArgument { index: 2 },
                    EffectBundle::default(),
                )],
                MirTerminator::new(
                    MirTerminatorKind::Branch {
                        condition: direct_branch_condition,
                        then_target: BlockId::new(4),
                        else_target: BlockId::new(5),
                    },
                    EffectBundle::default(),
                ),
            ),
            MirBlock::new(
                BlockId::new(3),
                vec![MirInstruction::new(
                    Some(resumed_branch_condition),
                    MirInstructionKind::LoadArgument { index: 2 },
                    EffectBundle::default(),
                )],
                MirTerminator::new(
                    MirTerminatorKind::Branch {
                        condition: resumed_branch_condition,
                        then_target: BlockId::new(4),
                        else_target: BlockId::new(5),
                    },
                    EffectBundle::default(),
                ),
            ),
            MirBlock::new(
                BlockId::new(4),
                vec![MirInstruction::new(
                    Some(then_value),
                    MirInstructionKind::ConstantI32(10),
                    EffectBundle::default(),
                )],
                MirTerminator::new(
                    MirTerminatorKind::Return {
                        value: Some(then_value),
                    },
                    EffectBundle::default(),
                ),
            ),
            MirBlock::new(
                BlockId::new(5),
                vec![MirInstruction::new(
                    Some(else_value),
                    MirInstructionKind::ConstantI32(20),
                    EffectBundle::default(),
                )],
                MirTerminator::new(
                    MirTerminatorKind::Return {
                        value: Some(else_value),
                    },
                    EffectBundle::default(),
                ),
            ),
        ],
    }
}

fn async_resume_split_nested_await_frontier_body() -> MirFunction {
    let activation = ValueId::new(1);
    let entry_condition = ValueId::new(2);
    let inner_condition = ValueId::new(3);
    let awaited_first = ValueId::new(4);
    let then_value = ValueId::new(5);
    let else_value = ValueId::new(6);
    let merged = ValueId::new(7);
    let awaited_second = ValueId::new(8);
    let resumed_second = ValueId::new(9);
    let result = ValueId::new(10);

    MirFunction {
        name: "resume_split_nested_frontier".to_string(),
        entry: BlockId::new(0),
        environment: EnvironmentContract::default(),
        blocks: vec![
            MirBlock::new(
                BlockId::new(0),
                vec![
                    MirInstruction::new(
                        Some(activation),
                        MirInstructionKind::LoadArgument { index: 0 },
                        EffectBundle::default(),
                    ),
                    MirInstruction::new(
                        Some(entry_condition),
                        MirInstructionKind::LoadArgument { index: 1 },
                        EffectBundle::default(),
                    ),
                ],
                MirTerminator::new(
                    MirTerminatorKind::Branch {
                        condition: entry_condition,
                        then_target: BlockId::new(1),
                        else_target: BlockId::new(2),
                    },
                    EffectBundle::default(),
                ),
            ),
            MirBlock::new(
                BlockId::new(1),
                vec![
                    MirInstruction::new(
                        Some(awaited_first),
                        MirInstructionKind::LoadLocation {
                            base: activation,
                            location: MemoryLocation::Field(FieldId::new(0)),
                        },
                        EffectBundle::default(),
                    ),
                    MirInstruction::new(
                        None,
                        MirInstructionKind::Await {
                            activation,
                            awaited: awaited_first,
                            resume_point: 1,
                        },
                        EffectBundle::default()
                            .with_allocation(AllocationBehavior::Nursery)
                            .with_safepoint(SafepointBehavior::Call),
                    ),
                ],
                MirTerminator::new(
                    MirTerminatorKind::Jump {
                        target: BlockId::new(3),
                        is_loop_backedge: false,
                    },
                    EffectBundle::default(),
                ),
            ),
            MirBlock::new(
                BlockId::new(2),
                Vec::new(),
                MirTerminator::new(
                    MirTerminatorKind::Jump {
                        target: BlockId::new(3),
                        is_loop_backedge: false,
                    },
                    EffectBundle::default(),
                ),
            ),
            MirBlock::new(
                BlockId::new(3),
                vec![MirInstruction::new(
                    Some(inner_condition),
                    MirInstructionKind::LoadArgument { index: 2 },
                    EffectBundle::default(),
                )],
                MirTerminator::new(
                    MirTerminatorKind::Branch {
                        condition: inner_condition,
                        then_target: BlockId::new(4),
                        else_target: BlockId::new(5),
                    },
                    EffectBundle::default(),
                ),
            ),
            MirBlock::new(
                BlockId::new(4),
                vec![MirInstruction::new(
                    Some(then_value),
                    MirInstructionKind::ConstantI32(11),
                    EffectBundle::default(),
                )],
                MirTerminator::new(
                    MirTerminatorKind::Jump {
                        target: BlockId::new(6),
                        is_loop_backedge: false,
                    },
                    EffectBundle::default(),
                ),
            ),
            MirBlock::new(
                BlockId::new(5),
                vec![MirInstruction::new(
                    Some(else_value),
                    MirInstructionKind::ConstantI32(22),
                    EffectBundle::default(),
                )],
                MirTerminator::new(
                    MirTerminatorKind::Jump {
                        target: BlockId::new(6),
                        is_loop_backedge: false,
                    },
                    EffectBundle::default(),
                ),
            ),
            MirBlock::new(
                BlockId::new(6),
                vec![
                    MirInstruction::new(
                        Some(merged),
                        MirInstructionKind::MergeValue {
                            inputs: vec![
                                (BlockId::new(4), then_value),
                                (BlockId::new(5), else_value),
                            ],
                        },
                        EffectBundle::default(),
                    ),
                    MirInstruction::new(
                        Some(awaited_second),
                        MirInstructionKind::LoadLocation {
                            base: activation,
                            location: MemoryLocation::Field(FieldId::new(10)),
                        },
                        EffectBundle::default(),
                    ),
                    MirInstruction::new(
                        None,
                        MirInstructionKind::Await {
                            activation,
                            awaited: awaited_second,
                            resume_point: 2,
                        },
                        EffectBundle::default()
                            .with_allocation(AllocationBehavior::Nursery)
                            .with_safepoint(SafepointBehavior::Call),
                    ),
                ],
                MirTerminator::new(
                    MirTerminatorKind::Jump {
                        target: BlockId::new(7),
                        is_loop_backedge: false,
                    },
                    EffectBundle::default(),
                ),
            ),
            MirBlock::new(
                BlockId::new(7),
                vec![
                    MirInstruction::new(
                        Some(resumed_second),
                        MirInstructionKind::LoadArgument { index: 3 },
                        EffectBundle::default(),
                    ),
                    MirInstruction::new(
                        Some(result),
                        MirInstructionKind::BinaryI32 {
                            op: I32BinaryOp::Add,
                            lhs: merged,
                            rhs: resumed_second,
                        },
                        EffectBundle::default(),
                    ),
                ],
                MirTerminator::new(
                    MirTerminatorKind::Return {
                        value: Some(result),
                    },
                    EffectBundle::default(),
                ),
            ),
        ],
    }
}

fn async_resume_split_config() -> AsyncSplitConfig {
    AsyncSplitConfig {
        outer_name: "resume_split_outer".to_string(),
        inner_name: "resume_split_inner".to_string(),
        inner_function_id: 7101,
        promise_site: AllocationSiteId::new(70),
        activation_site: AllocationSiteId::new(71),
        metadata: CallableMetadataId::new(72),
        realm_source: AsyncSplitValueSource::Argument(0),
        receiver_source: AsyncSplitValueSource::Argument(1),
        initial_resume_point: 0,
        captured_arguments: vec![AsyncActivationCapture {
            argument_index: 2,
            location: MemoryLocation::Field(FieldId::new(0)),
            edge_kind: HeapEdgeKind::TaggedValue,
            barrier: WriteBarrierPlan::Post,
        }],
        register_activation_helper: None,
        process_post_call_helper: None,
        settle_fulfill_helper: RuntimeHelperId::new(730),
        settle_reject_helper: RuntimeHelperId::new(731),
        invalid_resume_helper: RuntimeHelperId::new(732),
    }
}

#[test]
fn async_resume_split_builds_outer_wrapper_and_inner_dispatch() {
    let split =
        split_async_resume_function(&async_resume_split_body(), &async_resume_split_config())
            .expect("async splitter should build outer and inner MIR functions");

    let outer = &split.outer.blocks[0];
    let realm_value = outer.instructions[0]
        .result
        .expect("outer wrapper should load the realm argument");
    let receiver_value = outer.instructions[1]
        .result
        .expect("outer wrapper should load the receiver argument");
    let captured = outer.instructions[2]
        .result
        .expect("outer wrapper should load captured arguments");
    let promise = outer.instructions[3]
        .result
        .expect("promise allocation should define a result");
    let activation = outer.instructions[4]
        .result
        .expect("activation creation should define a result");
    let initial_kind = outer.instructions[6]
        .result
        .expect("initial resume kind should define a result");
    let initial_resume_point = outer.instructions[7]
        .result
        .expect("initial resume point should define a result");
    let initial_resume_value = outer.instructions[8]
        .result
        .expect("initial resume payload should define a result");

    assert!(matches!(
        outer.instructions[3].kind,
        MirInstructionKind::Allocate {
            site,
            family: AllocationFamily::Promise,
        } if site == AllocationSiteId::new(70)
    ));
    assert!(matches!(
        outer.instructions[4].kind,
        MirInstructionKind::CreateAsyncActivation {
            site,
            metadata,
            environment: None,
            result_promise,
            realm: outer_realm,
            receiver: outer_receiver,
            initial_resume_point: 0,
        } if site == AllocationSiteId::new(71)
            && metadata == CallableMetadataId::new(72)
            && result_promise == promise
            && outer_realm == realm_value
            && outer_receiver == receiver_value
    ));
    assert!(matches!(
        outer.instructions[5].kind,
        MirInstructionKind::StoreLocation {
            base,
            location: MemoryLocation::Field(field),
            value,
            edge_kind: HeapEdgeKind::TaggedValue,
        } if base == activation && field == FieldId::new(0) && value == captured
    ));
    assert!(matches!(
        outer.instructions[9].kind,
        MirInstructionKind::Call {
            target: CallTarget::ManagedFunction(7101),
            abi: CallAbi::Managed,
            ref args,
            host_wait: None,
        } if args == &vec![activation, initial_kind, initial_resume_point, initial_resume_value]
    ));

    let inner_dispatch = split
        .inner
        .blocks
        .iter()
        .find(|block| block.id == split.inner.entry)
        .expect("inner dispatch entry should exist");
    assert!(matches!(
        inner_dispatch.terminator.kind,
        MirTerminatorKind::Branch {
            then_target,
            ..
        } if then_target == BlockId::new(0)
    ));

    let suspended_block = split
        .inner
        .blocks
        .iter()
        .find(|block| block.id == BlockId::new(0))
        .expect("rewritten suspend block should exist");
    assert!(matches!(
        suspended_block
            .instructions
            .last()
            .expect("await should remain")
            .kind,
        MirInstructionKind::Await {
            resume_point: 1,
            ..
        }
    ));
    assert!(matches!(
        suspended_block.terminator.kind,
        MirTerminatorKind::Return { value: None }
    ));

    let completion_block = split
        .inner
        .blocks
        .iter()
        .find(|block| block.id == BlockId::new(1))
        .expect("rewritten completion block should exist");
    assert!(matches!(
        completion_block.instructions.last().expect("settle helper call should exist").kind,
        MirInstructionKind::Call {
            target: CallTarget::RuntimeHelper(helper),
            abi: CallAbi::RuntimeSafepoint,
            ref args,
            host_wait: None,
        } if helper == RuntimeHelperId::new(730) && args[1] == ValueId::new(5)
    ));
    assert!(matches!(
        completion_block.terminator.kind,
        MirTerminatorKind::Return { value: None }
    ));

    let reject_resume_block = split
        .inner
        .blocks
        .iter()
        .find(|block| {
            block.instructions.iter().any(|instruction| {
                matches!(
                    instruction.kind,
                    MirInstructionKind::Call {
                        target: CallTarget::RuntimeHelper(helper),
                        ..
                    } if helper == RuntimeHelperId::new(731)
                )
            })
        })
        .expect("throw re-entry block should settle the async rejection");
    assert!(matches!(
        reject_resume_block.terminator.kind,
        MirTerminatorKind::Return { value: None }
    ));
}

#[test]
fn async_resume_split_spills_pre_suspension_values_through_activation() {
    let mut body = async_resume_split_body();
    body.blocks[1].instructions[2] = MirInstruction::new(
        Some(ValueId::new(5)),
        MirInstructionKind::BinaryI32 {
            op: I32BinaryOp::Add,
            lhs: ValueId::new(2),
            rhs: ValueId::new(4),
        },
        EffectBundle::default(),
    );

    let split = split_async_resume_function(&body, &async_resume_split_config())
        .expect("async splitter should spill live values through the activation");
    let suspended_block = split
        .inner
        .blocks
        .iter()
        .find(|block| block.id == BlockId::new(0))
        .expect("rewritten suspend block should exist");
    assert!(
        suspended_block
            .instructions
            .iter()
            .any(|instruction| matches!(
                instruction.kind,
                MirInstructionKind::StoreLocation {
                    base,
                    location: MemoryLocation::Field(field),
                    value,
                    edge_kind: HeapEdgeKind::TaggedValue,
                } if base == ValueId::new(1) && field == FieldId::new(1) && value == ValueId::new(2)
            )),
        "suspend block should spill the pre-suspension awaited value"
    );

    let completion_block = split
        .inner
        .blocks
        .iter()
        .find(|block| block.id == BlockId::new(1))
        .expect("rewritten completion block should exist");
    let spilled_reload = completion_block
        .instructions
        .iter()
        .find_map(|instruction| match instruction.kind {
            MirInstructionKind::LoadLocation {
                base,
                location: MemoryLocation::Field(field),
            } if base != ValueId::new(1) && field == FieldId::new(1) => instruction.result,
            _ => None,
        })
        .expect("completion block should reload the spilled value");
    assert!(
        completion_block
            .instructions
            .iter()
            .any(|instruction| matches!(
                instruction.kind,
                MirInstructionKind::BinaryI32 {
                    op: I32BinaryOp::Add,
                    lhs,
                    rhs,
                } if lhs == spilled_reload && rhs == ValueId::new(4)
            )),
        "completion block should use the reloaded spilled value"
    );
}

#[test]
fn async_resume_split_clones_mixed_entry_resume_regions() {
    let split = split_async_resume_function(
        &async_resume_split_mixed_entry_body(),
        &async_resume_split_config(),
    )
    .expect("async splitter should clone mixed-entry continuation regions");
    let settle_blocks = split
        .inner
        .blocks
        .iter()
        .filter(|block| {
            block.instructions.iter().any(|instruction| {
                matches!(
                    instruction.kind,
                    MirInstructionKind::Call {
                        target: CallTarget::RuntimeHelper(helper),
                        ..
                    } if helper == RuntimeHelperId::new(730)
                )
            })
        })
        .count();
    assert!(
        settle_blocks >= 2,
        "mixed-entry splitting should keep the direct completion block and add a resumed clone"
    );
}

#[test]
fn async_resume_split_clones_sibling_overlapping_resume_regions() {
    let split = split_async_resume_function(
        &async_resume_split_sibling_overlap_body(),
        &async_resume_split_config(),
    )
    .expect("async splitter should clone sibling-overlapping continuation regions");
    let settle_blocks = split
        .inner
        .blocks
        .iter()
        .filter(|block| {
            block.instructions.iter().any(|instruction| {
                matches!(
                    instruction.kind,
                    MirInstructionKind::Call {
                        target: CallTarget::RuntimeHelper(helper),
                        ..
                    } if helper == RuntimeHelperId::new(730)
                )
            })
        })
        .count();
    assert!(
        settle_blocks >= 3,
        "sibling-overlapping continuation splitting should keep the shared tail and add a clone per resume point"
    );
}

#[test]
fn async_resume_split_clones_multi_root_resume_regions() {
    let split = split_async_resume_function(
        &async_resume_split_multi_root_body(),
        &async_resume_split_config(),
    )
    .expect("async splitter should clone all shared tails needed by a multi-root continuation");
    let settle_blocks = split
        .inner
        .blocks
        .iter()
        .filter(|block| {
            block.instructions.iter().any(|instruction| {
                matches!(
                    instruction.kind,
                    MirInstructionKind::Call {
                        target: CallTarget::RuntimeHelper(helper),
                        ..
                    } if helper == RuntimeHelperId::new(730)
                )
            })
        })
        .count();
    assert!(
        settle_blocks >= 3,
        "multi-root splitting should keep the original completion path and clone one shared tail per root"
    );
}

#[test]
fn async_resume_split_preserves_merge_inputs_when_clones_reenter_nested_await_frontiers() {
    let split = split_async_resume_function(
        &async_resume_split_nested_await_frontier_body(),
        &async_resume_split_config(),
    )
    .expect(
        "async splitter should clone through nested-await frontiers without losing merge inputs",
    );
    let frontier_block = split
        .inner
        .blocks
        .iter()
        .find(|block| block.id == BlockId::new(6))
        .expect("nested await frontier block should remain in the rewritten MIR");
    let merge_inputs = frontier_block
        .instructions
        .iter()
        .find_map(|instruction| match &instruction.kind {
            MirInstructionKind::MergeValue { inputs } => Some(inputs.clone()),
            _ => None,
        })
        .expect("frontier block should keep its merge");
    assert!(
        merge_inputs
            .iter()
            .any(|(predecessor, _)| *predecessor == BlockId::new(4)),
        "frontier merge should retain the original then predecessor"
    );
    assert!(
        merge_inputs
            .iter()
            .any(|(predecessor, _)| *predecessor == BlockId::new(5)),
        "frontier merge should retain the original else predecessor"
    );
    assert!(
        merge_inputs
            .iter()
            .filter(|(predecessor, _)| predecessor.raw() > 7)
            .count()
            >= 2,
        "frontier merge should add cloned predecessor aliases for resumed re-entry"
    );
    assert!(matches!(
        frontier_block
            .instructions
            .last()
            .expect("nested await should remain")
            .kind,
        MirInstructionKind::Await {
            resume_point: 2,
            ..
        }
    ));
}

#[test]
fn async_resume_split_lowers_to_existing_mir_and_lir_calls() {
    let split =
        split_async_resume_function(&async_resume_split_body(), &async_resume_split_config())
            .expect("async splitter should produce MIR");
    let outer = lower_mir_to_lir(&split.outer).expect("outer wrapper should lower to LIR");
    let inner =
        lower_mir_to_lir(&split.inner).expect("inner resume dispatcher should lower to LIR");

    let outer_calls: Vec<_> = outer
        .blocks
        .iter()
        .flat_map(|block| block.instructions.iter())
        .filter_map(|instruction| match instruction {
            LirInstruction::Call(call) => Some(call),
            _ => None,
        })
        .collect();
    assert!(outer_calls.iter().any(|call| {
        matches!(call.target, CallTarget::ManagedFunction(7101))
            && call
                .gc_point
                .as_ref()
                .is_some_and(|gc_point| gc_point.kind == SafepointBehavior::Call)
    }));

    let inner_calls: Vec<_> = inner
        .blocks
        .iter()
        .flat_map(|block| block.instructions.iter())
        .filter_map(|instruction| match instruction {
            LirInstruction::Call(call) => Some(call),
            _ => None,
        })
        .collect();
    assert!(inner_calls.iter().any(|call| {
        matches!(call.target, CallTarget::RuntimeHelper(helper) if helper == RuntimeHelperId::new(730))
    }));
    assert!(inner_calls.iter().any(|call| {
        matches!(call.target, CallTarget::RuntimeHelper(helper) if helper == RuntimeHelperId::new(731))
    }));
    assert!(
        inner
            .blocks
            .iter()
            .flat_map(|block| block.instructions.iter())
            .any(|instruction| matches!(
                instruction,
                LirInstruction::Await {
                    resume_point: 1,
                    ..
                }
            ))
    );
}

#[test]
fn closure_creation_safepoint_derives_environment_and_capture_roots() {
    let lowered =
        lower_mir_to_lir(&lower_hir_to_mir(&closure_hir()).expect("HIR lowering should succeed"))
            .expect("MIR lowering should expand closure creation");
    let layout = derive_aot_function_layout(
        &lowered,
        &AotFunctionLayoutSeed {
            function_id: 7301,
            begin_offset: 0,
            end_offset: 48,
            unwind_record_id: 9301,
            unwind: unwind_record(9301),
            debug_record: debug_record(7301, 12301, 0, "tests/closure.ts", "closure_factory", 50),
            safepoints: vec![AotSafepointLayoutSeed {
                id: SafepointId::new(1),
                code_offset: 16,
                frame_size: 48,
                values: vec![
                    StackMapValueLocation {
                        value: ValueId::new(1),
                        location_kind: StackMapLocationKind::Register,
                        root_kind_override: None,
                        register_id: 5,
                        offset_or_index: 0,
                        flags: 0,
                    },
                    StackMapValueLocation {
                        value: ValueId::new(2),
                        location_kind: StackMapLocationKind::CfaOffset,
                        root_kind_override: None,
                        register_id: 0,
                        offset_or_index: -8,
                        flags: 0,
                    },
                    StackMapValueLocation {
                        value: ValueId::new(3),
                        location_kind: StackMapLocationKind::CfaOffset,
                        root_kind_override: None,
                        register_id: 0,
                        offset_or_index: -16,
                        flags: 0,
                    },
                    StackMapValueLocation {
                        value: ValueId::new(4),
                        location_kind: StackMapLocationKind::FrameBaseOffset,
                        root_kind_override: None,
                        register_id: 0,
                        offset_or_index: -32,
                        flags: 0,
                    },
                ],
            }],
        },
    )
    .expect("layout derivation should succeed");
    assert_eq!(layout.safepoints.len(), 1);
    assert_eq!(
        layout.safepoints[0].roots,
        vec![
            StackMapRootBinding {
                value: ValueId::new(1),
                location_kind: StackMapLocationKind::Register,
                root_kind: StackMapRootKind::TaggedValue,
                register_id: 5,
                offset_or_index: 0,
                flags: 0,
            },
            StackMapRootBinding {
                value: ValueId::new(2),
                location_kind: StackMapLocationKind::CfaOffset,
                root_kind: StackMapRootKind::TaggedValue,
                register_id: 0,
                offset_or_index: -8,
                flags: 0,
            },
            StackMapRootBinding {
                value: ValueId::new(3),
                location_kind: StackMapLocationKind::CfaOffset,
                root_kind: StackMapRootKind::HeapObject,
                register_id: 0,
                offset_or_index: -16,
                flags: 0,
            },
            StackMapRootBinding {
                value: ValueId::new(4),
                location_kind: StackMapLocationKind::FrameBaseOffset,
                root_kind: StackMapRootKind::EnvironmentObject,
                register_id: 0,
                offset_or_index: -32,
                flags: 0,
            },
        ]
    );
}

#[test]
fn verifier_rejects_gc_store_without_barrier() {
    let mut function = sample_function();
    function.blocks[0].instructions[2].effects.barrier = WriteBarrierPlan::None;
    let error = verify_mir_function(&function).expect_err("verifier should reject missing barrier");
    assert!(
        error
            .to_string()
            .contains("requires an explicit write barrier")
    );
}

#[test]
fn verifier_rejects_allocation_without_safepoint_metadata() {
    let mut function = sample_function();
    function.blocks[0].instructions[3].effects.safepoint = SafepointBehavior::None;
    let error =
        verify_mir_function(&function).expect_err("verifier should reject missing safepoint");
    assert!(
        error
            .to_string()
            .contains("allocates without a safepoint policy")
    );
}

#[test]
fn verifier_rejects_unknown_unwind_target() {
    let mut function = sample_function();
    function.blocks[0].instructions[4].effects.exception = ExceptionBehavior::MayThrow {
        unwind: BlockId::new(99),
    };
    let error = verify_mir_function(&function).expect_err("verifier should reject bad unwind");
    assert!(
        error
            .to_string()
            .contains("instruction unwinds to an unknown block")
    );
}

#[test]
fn verifier_rejects_merge_values_without_full_predecessor_coverage() {
    let condition = ValueId::new(1);
    let then_value = ValueId::new(2);
    let else_value = ValueId::new(3);
    let merged = ValueId::new(4);

    let function = MirFunction {
        name: "bad_merge".to_string(),
        entry: BlockId::new(0),
        environment: EnvironmentContract::default(),
        blocks: vec![
            MirBlock::new(
                BlockId::new(0),
                vec![MirInstruction::new(
                    Some(condition),
                    MirInstructionKind::LoadArgument { index: 0 },
                    EffectBundle::default(),
                )],
                MirTerminator::new(
                    MirTerminatorKind::Branch {
                        condition,
                        then_target: BlockId::new(1),
                        else_target: BlockId::new(2),
                    },
                    EffectBundle::default(),
                ),
            ),
            MirBlock::new(
                BlockId::new(1),
                vec![MirInstruction::new(
                    Some(then_value),
                    MirInstructionKind::ConstantI32(3),
                    EffectBundle::default(),
                )],
                MirTerminator::new(
                    MirTerminatorKind::Jump {
                        target: BlockId::new(3),
                        is_loop_backedge: false,
                    },
                    EffectBundle::default(),
                ),
            ),
            MirBlock::new(
                BlockId::new(2),
                vec![MirInstruction::new(
                    Some(else_value),
                    MirInstructionKind::ConstantI32(4),
                    EffectBundle::default(),
                )],
                MirTerminator::new(
                    MirTerminatorKind::Jump {
                        target: BlockId::new(3),
                        is_loop_backedge: false,
                    },
                    EffectBundle::default(),
                ),
            ),
            MirBlock::new(
                BlockId::new(3),
                vec![MirInstruction::new(
                    Some(merged),
                    MirInstructionKind::MergeValue {
                        inputs: vec![(BlockId::new(1), then_value)],
                    },
                    EffectBundle::default(),
                )],
                MirTerminator::new(
                    MirTerminatorKind::Return {
                        value: Some(merged),
                    },
                    EffectBundle::default(),
                ),
            ),
        ],
    };

    let error = verify_mir_function(&function)
        .expect_err("verifier should reject merge values missing a predecessor input");
    assert!(
        error
            .to_string()
            .contains("merge value is missing predecessor mappings for blocks 2")
    );
}

#[test]
fn verifier_rejects_runtime_helper_abi_on_non_helper_target() {
    let mut function = sample_function();
    function.blocks[0].instructions[4].kind = MirInstructionKind::Call {
        target: CallTarget::ManagedFunction(77),
        abi: CallAbi::RuntimeSafepoint,
        args: vec![ValueId::new(3), ValueId::new(2)],
        host_wait: None,
    };
    let error =
        verify_mir_function(&function).expect_err("verifier should reject non-helper runtime ABI");
    assert!(
        error
            .to_string()
            .contains("RuntimeSafepoint call must target a runtime helper")
    );
}

#[test]
fn verifier_rejects_managed_abi_on_jit_fragment_target() {
    let mut function = managed_direct_function();
    function.blocks[0].instructions[2].kind = MirInstructionKind::Call {
        target: CallTarget::JitFragment(901),
        abi: CallAbi::Managed,
        args: vec![ValueId::new(1), ValueId::new(2)],
        host_wait: None,
    };
    let error = verify_mir_function(&function)
        .expect_err("verifier should reject invalid managed-call target");
    assert!(
        error
            .to_string()
            .contains("Managed call must target a managed function or indirect callee")
    );
}

#[test]
fn lowering_inserts_barriers_and_explicit_gc_points() {
    let lowered = lower_mir_to_lir(&sample_function()).expect("lowering should succeed");
    let entry = &lowered.blocks[0];
    assert!(matches!(
        entry.instructions[0],
        LirInstruction::LoadArgument {
            result,
            index: 0
        } if result == ValueId::new(1)
    ));
    assert!(matches!(
        entry.instructions[2],
        LirInstruction::LoadLocation {
            result,
            base,
            location: MemoryLocation::Field(field),
        } if result == ValueId::new(5) && base == ValueId::new(1) && field == FieldId::new(0)
    ));
    assert!(matches!(
        entry.instructions[3],
        LirInstruction::WriteBarrier { .. }
    ));
    assert!(matches!(
        entry.instructions[4],
        LirInstruction::StoreLocation { .. }
    ));
    assert!(matches!(
        entry.instructions[5],
        LirInstruction::WriteBarrier { .. }
    ));
    assert!(matches!(
        entry.instructions[6],
        LirInstruction::Allocate { .. }
    ));
    assert!(matches!(
        entry.instructions[7],
        LirInstruction::Safepoint(ref safepoint)
            if safepoint.kind == SafepointBehavior::AllocationSlowPath
    ));
    assert_eq!(
        entry.instructions[3].effects().barrier,
        WriteBarrierPlan::Pre
    );
    assert_eq!(
        entry.instructions[5].effects().barrier,
        WriteBarrierPlan::Post
    );
    match &entry.instructions[8] {
        LirInstruction::Call(call) => {
            let safepoint = call
                .gc_point
                .as_ref()
                .expect("call safepoint should be explicit in LIR");
            assert_eq!(safepoint.id, SafepointId::new(2));
            assert_eq!(safepoint.kind, SafepointBehavior::Call);
            assert_eq!(call.abi, CallAbi::RuntimeSafepoint);
        }
        other => panic!("expected lowered call, got {other:?}"),
    }

    let loop_block = &lowered.blocks[1];
    assert!(matches!(
        loop_block.instructions.as_slice(),
        [LirInstruction::Safepoint(safepoint)]
            if safepoint.kind == SafepointBehavior::LoopBackedge && safepoint.id == SafepointId::new(3)
    ));

    let safepoints = lowered
        .safepoints()
        .into_iter()
        .map(|safepoint| (safepoint.id, safepoint.kind))
        .collect::<Vec<_>>();
    assert_eq!(
        safepoints,
        vec![
            (SafepointId::new(1), SafepointBehavior::AllocationSlowPath),
            (SafepointId::new(2), SafepointBehavior::Call),
            (SafepointId::new(3), SafepointBehavior::LoopBackedge),
        ]
    );
}

#[test]
fn lowering_elides_barriers_for_stores_into_unpublished_local_bases() {
    let payload = ValueId::new(1);
    let owner = ValueId::new(2);
    let function = MirFunction {
        name: "local_store_elision".to_string(),
        entry: BlockId::new(0),
        environment: EnvironmentContract::default(),
        blocks: vec![MirBlock::new(
            BlockId::new(0),
            vec![
                MirInstruction::new(
                    Some(payload),
                    MirInstructionKind::LoadArgument { index: 0 },
                    EffectBundle::default(),
                ),
                MirInstruction::new(
                    Some(owner),
                    MirInstructionKind::Allocate {
                        site: AllocationSiteId::new(801),
                        family: AllocationFamily::Object,
                    },
                    EffectBundle::default(),
                ),
                MirInstruction::new(
                    None,
                    MirInstructionKind::StoreLocation {
                        base: owner,
                        location: MemoryLocation::Field(FieldId::new(0)),
                        value: payload,
                        edge_kind: HeapEdgeKind::TaggedValue,
                    },
                    EffectBundle::default().with_barrier(WriteBarrierPlan::PreAndPost),
                ),
            ],
            MirTerminator::new(
                MirTerminatorKind::Return { value: None },
                EffectBundle::default(),
            ),
        )],
    };

    let lowered = lower_mir_to_lir(&function).expect("lowering should succeed");
    let entry = &lowered.blocks[0];
    assert_eq!(
        entry.instructions,
        vec![
            LirInstruction::LoadArgument {
                result: payload,
                index: 0,
            },
            LirInstruction::Allocate {
                result: owner,
                site: AllocationSiteId::new(801),
                family: AllocationFamily::Object,
            },
            LirInstruction::StoreLocation {
                base: owner,
                location: MemoryLocation::Field(FieldId::new(0)),
                value: payload,
                edge_kind: HeapEdgeKind::TaggedValue,
            },
        ]
    );
}

#[test]
fn lowering_elides_barriers_before_later_publication() {
    let payload = ValueId::new(1);
    let owner = ValueId::new(2);
    let function = MirFunction {
        name: "publish_after_store".to_string(),
        entry: BlockId::new(0),
        environment: EnvironmentContract::default(),
        blocks: vec![MirBlock::new(
            BlockId::new(0),
            vec![
                MirInstruction::new(
                    Some(payload),
                    MirInstructionKind::LoadArgument { index: 0 },
                    EffectBundle::default(),
                ),
                MirInstruction::new(
                    Some(owner),
                    MirInstructionKind::Allocate {
                        site: AllocationSiteId::new(802),
                        family: AllocationFamily::Object,
                    },
                    EffectBundle::default(),
                ),
                MirInstruction::new(
                    None,
                    MirInstructionKind::StoreLocation {
                        base: owner,
                        location: MemoryLocation::Field(FieldId::new(0)),
                        value: payload,
                        edge_kind: HeapEdgeKind::TaggedValue,
                    },
                    EffectBundle::default().with_barrier(WriteBarrierPlan::PreAndPost),
                ),
                MirInstruction::new(
                    None,
                    MirInstructionKind::Call {
                        target: CallTarget::ManagedFunction(88),
                        abi: CallAbi::Managed,
                        args: vec![owner],
                        host_wait: None,
                    },
                    EffectBundle::default().with_safepoint(SafepointBehavior::Call),
                ),
            ],
            MirTerminator::new(
                MirTerminatorKind::Return { value: None },
                EffectBundle::default(),
            ),
        )],
    };

    let lowered = lower_mir_to_lir(&function).expect("lowering should succeed");
    assert_eq!(
        lowered
            .blocks
            .iter()
            .flat_map(|block| &block.instructions)
            .filter(|instruction| matches!(instruction, LirInstruction::WriteBarrier { .. }))
            .count(),
        0
    );
    assert!(
        lowered.blocks[0]
            .instructions
            .iter()
            .any(|instruction| matches!(
                instruction,
                LirInstruction::StoreLocation {
                    base,
                    location: MemoryLocation::Field(field),
                    value,
                    edge_kind: HeapEdgeKind::TaggedValue,
                } if *base == owner && *field == FieldId::new(0) && *value == payload
            ))
    );
}

#[test]
fn lowering_keeps_barriers_when_only_some_incoming_paths_publish_the_base() {
    let condition = ValueId::new(1);
    let payload = ValueId::new(2);
    let owner = ValueId::new(3);
    let function = MirFunction {
        name: "publish_on_one_path".to_string(),
        entry: BlockId::new(0),
        environment: EnvironmentContract::default(),
        blocks: vec![
            MirBlock::new(
                BlockId::new(0),
                vec![
                    MirInstruction::new(
                        Some(condition),
                        MirInstructionKind::LoadArgument { index: 0 },
                        EffectBundle::default(),
                    ),
                    MirInstruction::new(
                        Some(payload),
                        MirInstructionKind::LoadArgument { index: 1 },
                        EffectBundle::default(),
                    ),
                    MirInstruction::new(
                        Some(owner),
                        MirInstructionKind::Allocate {
                            site: AllocationSiteId::new(803),
                            family: AllocationFamily::Object,
                        },
                        EffectBundle::default(),
                    ),
                ],
                MirTerminator::new(
                    MirTerminatorKind::Branch {
                        condition,
                        then_target: BlockId::new(1),
                        else_target: BlockId::new(2),
                    },
                    EffectBundle::default(),
                ),
            ),
            MirBlock::new(
                BlockId::new(1),
                vec![MirInstruction::new(
                    None,
                    MirInstructionKind::Call {
                        target: CallTarget::ManagedFunction(89),
                        abi: CallAbi::Managed,
                        args: vec![owner],
                        host_wait: None,
                    },
                    EffectBundle::default().with_safepoint(SafepointBehavior::Call),
                )],
                MirTerminator::new(
                    MirTerminatorKind::Jump {
                        target: BlockId::new(3),
                        is_loop_backedge: false,
                    },
                    EffectBundle::default(),
                ),
            ),
            MirBlock::new(
                BlockId::new(2),
                Vec::new(),
                MirTerminator::new(
                    MirTerminatorKind::Jump {
                        target: BlockId::new(3),
                        is_loop_backedge: false,
                    },
                    EffectBundle::default(),
                ),
            ),
            MirBlock::new(
                BlockId::new(3),
                vec![MirInstruction::new(
                    None,
                    MirInstructionKind::StoreLocation {
                        base: owner,
                        location: MemoryLocation::Field(FieldId::new(0)),
                        value: payload,
                        edge_kind: HeapEdgeKind::TaggedValue,
                    },
                    EffectBundle::default().with_barrier(WriteBarrierPlan::PreAndPost),
                )],
                MirTerminator::new(
                    MirTerminatorKind::Return { value: None },
                    EffectBundle::default(),
                ),
            ),
        ],
    };

    let lowered = lower_mir_to_lir(&function).expect("lowering should succeed");
    let join = lowered
        .blocks
        .iter()
        .find(|block| block.id == BlockId::new(3))
        .expect("join block should lower");
    assert!(matches!(
        join.instructions.as_slice(),
        [
            LirInstruction::LoadLocation { .. },
            LirInstruction::WriteBarrier {
                placement: ts4::compiler::BarrierPlacement::Pre,
                ..
            },
            LirInstruction::StoreLocation { .. },
            LirInstruction::WriteBarrier {
                placement: ts4::compiler::BarrierPlacement::Post,
                ..
            }
        ]
    ));
}

#[test]
fn resumable_outer_wrappers_elide_capture_store_barriers_before_publication() {
    let async_split =
        split_async_resume_function(&async_resume_split_body(), &async_resume_split_config())
            .expect("async splitter should produce MIR");
    let async_outer = lower_mir_to_lir(&async_split.outer).expect("outer wrapper should lower");
    assert!(
        async_outer
            .blocks
            .iter()
            .flat_map(|block| &block.instructions)
            .any(|instruction| matches!(instruction, LirInstruction::StoreLocation { .. }))
    );
    assert_eq!(
        async_outer
            .blocks
            .iter()
            .flat_map(|block| &block.instructions)
            .filter(|instruction| matches!(instruction, LirInstruction::WriteBarrier { .. }))
            .count(),
        0
    );

    let generator_split = split_generator_resume_function(
        &generator_resume_split_body(),
        &generator_resume_split_config(),
    )
    .expect("generator splitter should produce MIR");
    let generator_outer =
        lower_mir_to_lir(&generator_split.outer).expect("outer wrapper should lower");
    assert!(
        generator_outer
            .blocks
            .iter()
            .flat_map(|block| &block.instructions)
            .any(|instruction| matches!(instruction, LirInstruction::StoreLocation { .. }))
    );
    assert_eq!(
        generator_outer
            .blocks
            .iter()
            .flat_map(|block| &block.instructions)
            .filter(|instruction| matches!(instruction, LirInstruction::WriteBarrier { .. }))
            .count(),
        0
    );
}

#[test]
fn barrier_lowering_uses_overwritten_values_and_explicit_fast_paths() {
    let lowered = lower_mir_to_lir(&sample_function()).expect("lowering should succeed");
    let barriers = lower_write_barriers(&lowered).expect("barrier lowering should succeed");
    assert_eq!(barriers.len(), 2);

    let pre = &barriers[0];
    assert_eq!(
        pre.origin,
        ts4::compiler::LoweringOrigin::instruction(BlockId::new(0), 2)
    );
    assert_eq!(pre.placement, ts4::compiler::BarrierPlacement::Pre);
    assert_eq!(pre.base, ValueId::new(1));
    assert_eq!(pre.location, MemoryLocation::Field(FieldId::new(0)));
    assert_eq!(pre.edge_kind, HeapEdgeKind::TaggedValue);
    match pre.kind {
        LoweredWriteBarrierKind::SatbPreWrite {
            previous_value,
            fast_path,
            slow_path,
        } => {
            assert_eq!(previous_value, ValueId::new(5));
            assert_eq!(
                fast_path,
                SatbPreWriteFastPath {
                    skip_unless_major_marking: true,
                    skip_unless_heap_reference: true,
                }
            );
            assert_eq!(
                slow_path,
                WriteBarrierEntrypoint::InvokeSatbPreWriteSlowPath
            );
        }
        other => panic!("expected SATB pre barrier plan, got {other:?}"),
    }
    assert_eq!(
        pre.slow_path_symbol(),
        "ts4::runtime::gc::write_barrier::invoke_satb_pre_write_slow_path"
    );

    let post = &barriers[1];
    assert_eq!(
        post.origin,
        ts4::compiler::LoweringOrigin::instruction(BlockId::new(0), 2)
    );
    assert_eq!(post.placement, ts4::compiler::BarrierPlacement::Post);
    assert_eq!(post.base, ValueId::new(1));
    assert_eq!(post.location, MemoryLocation::Field(FieldId::new(0)));
    assert_eq!(post.edge_kind, HeapEdgeKind::TaggedValue);
    match post.kind {
        LoweredWriteBarrierKind::RememberedSetPostWrite {
            new_value,
            fast_path,
            slow_path,
        } => {
            assert_eq!(new_value, ValueId::new(2));
            assert_eq!(
                fast_path,
                RememberedSetFastPath {
                    compute_card_index_from_slot: true,
                    skip_unless_heap_reference: true,
                    skip_unless_young_target: true,
                    skip_if_card_already_dirty: true,
                }
            );
            assert_eq!(
                slow_path,
                WriteBarrierEntrypoint::InvokeRememberedSetSlowPath
            );
        }
        other => panic!("expected remembered-set post barrier plan, got {other:?}"),
    }
    assert_eq!(
        post.slow_path_symbol(),
        "ts4::runtime::gc::write_barrier::invoke_remembered_set_slow_path"
    );
}

#[test]
fn runtime_helper_planner_selects_runtime_entrypoints() {
    let lowered = lower_mir_to_lir(&sample_function()).expect("lowering should succeed");
    let plans = plan_runtime_helper_calls(&lowered).expect("planning should succeed");
    assert_eq!(plans.len(), 1);
    assert_eq!(
        plans[0].origin,
        ts4::compiler::LoweringOrigin::instruction(BlockId::new(0), 4)
    );
    assert_eq!(plans[0].helper_id, RuntimeHelperId::new(9));
    assert_eq!(
        plans[0].entrypoint,
        RuntimeHelperEntrypoint::InvokeRuntimeHelper
    );
    assert_eq!(plans[0].frame_kind, Some(NativeFrameKind::RuntimeHelper));
    assert_eq!(plans[0].scope_flags, HandleScopeFlags::NONE);
    assert_eq!(plans[0].safepoint, Some(SafepointId::new(2)));
}

#[test]
fn runtime_helper_planner_distinguishes_no_safepoint_helpers() {
    let lowered =
        lower_mir_to_lir(&runtime_no_safepoint_function()).expect("lowering should succeed");
    let plans = plan_runtime_helper_calls(&lowered).expect("planning should succeed");
    assert_eq!(plans.len(), 1);
    assert_eq!(
        plans[0].entrypoint,
        RuntimeHelperEntrypoint::InvokeNoSafepointRuntimeHelper
    );
    assert_eq!(plans[0].frame_kind, None);
    assert_eq!(plans[0].scope_flags, HandleScopeFlags::NONE);
    assert_eq!(plans[0].safepoint, None);
}

#[test]
fn js_call_planner_distinguishes_managed_and_jit_entrypoints() {
    let managed_direct = plan_js_calls(
        &lower_mir_to_lir(&managed_direct_function()).expect("lowering should succeed"),
    )
    .expect("planning should succeed");
    assert_eq!(managed_direct.len(), 1);
    assert_eq!(managed_direct[0].abi, CallAbi::Managed);
    assert_eq!(
        managed_direct[0].entrypoint,
        JsCallEntrypoint::ManagedDirect
    );
    assert_eq!(managed_direct[0].target, JsCallTarget::ManagedFunction(77));
    assert_eq!(managed_direct[0].safepoint, SafepointId::new(1));

    let managed_indirect = plan_js_calls(
        &lower_mir_to_lir(&managed_indirect_function()).expect("lowering should succeed"),
    )
    .expect("planning should succeed");
    assert_eq!(managed_indirect.len(), 1);
    assert_eq!(
        managed_indirect[0].entrypoint,
        JsCallEntrypoint::ManagedIndirect
    );
    assert_eq!(
        managed_indirect[0].target,
        JsCallTarget::Indirect(ValueId::new(1))
    );

    let jit_entry =
        plan_js_calls(&lower_mir_to_lir(&jit_entry_function()).expect("lowering should succeed"))
            .expect("planning should succeed");
    assert_eq!(jit_entry.len(), 1);
    assert_eq!(jit_entry[0].abi, CallAbi::JitEntry);
    assert_eq!(jit_entry[0].entrypoint, JsCallEntrypoint::JitEntryDirect);
    assert_eq!(jit_entry[0].target, JsCallTarget::JitFragment(501));

    let jit_callback = plan_js_calls(
        &lower_mir_to_lir(&jit_callback_indirect_function()).expect("lowering should succeed"),
    )
    .expect("planning should succeed");
    assert_eq!(jit_callback.len(), 1);
    assert_eq!(jit_callback[0].abi, CallAbi::JitCallback);
    assert_eq!(
        jit_callback[0].entrypoint,
        JsCallEntrypoint::JitCallbackIndirect
    );
    assert_eq!(
        jit_callback[0].target,
        JsCallTarget::Indirect(ValueId::new(1))
    );
}

#[test]
fn js_call_lowering_preserves_direct_and_indirect_call_shapes() {
    let managed_direct = lower_js_calls(
        &lower_mir_to_lir(&managed_direct_function()).expect("lowering should succeed"),
    )
    .expect("call lowering should succeed");
    assert_eq!(managed_direct.len(), 1);
    let direct = &managed_direct[0];
    assert_eq!(direct.entrypoint, JsCallEntrypoint::ManagedDirect);
    assert_eq!(direct.target, JsCallTarget::ManagedFunction(77));
    assert_eq!(direct.arguments, vec![ValueId::new(1), ValueId::new(2)]);
    assert_eq!(direct.result, Some(ValueId::new(3)));
    assert_eq!(direct.safepoint, SafepointId::new(1));

    let jit_callback = lower_js_calls(
        &lower_mir_to_lir(&jit_callback_indirect_function()).expect("lowering should succeed"),
    )
    .expect("call lowering should succeed");
    assert_eq!(jit_callback.len(), 1);
    let indirect = &jit_callback[0];
    assert_eq!(indirect.entrypoint, JsCallEntrypoint::JitCallbackIndirect);
    assert_eq!(indirect.target, JsCallTarget::Indirect(ValueId::new(1)));
    assert_eq!(indirect.arguments, vec![ValueId::new(2)]);
    assert_eq!(indirect.result, Some(ValueId::new(3)));
    assert_eq!(indirect.safepoint, SafepointId::new(1));
}

#[test]
fn verifier_rejects_foreign_calls_requesting_hidden_safepoints() {
    let mut function = foreign_direct_function();
    function.blocks[0].instructions[1].effects =
        EffectBundle::default().with_safepoint(SafepointBehavior::Call);
    let error = verify_mir_function(&function)
        .expect_err("foreign calls must keep safepoints explicit and out of the shim boundary");
    assert!(
        error
            .to_string()
            .contains("Foreign call may not request a safepoint")
    );
}

#[test]
fn verifier_rejects_foreign_wait_metadata_without_native_safe_transition() {
    let mut function = blocking_foreign_function();
    if let MirInstructionKind::Call { host_wait, .. } = &mut function.blocks[0].instructions[1].kind
    {
        *host_wait =
            Some(HostWaitSite::new(HostWaitKind::HostIo, "uv.poll").with_interruptible(true));
    }
    let error = verify_mir_function(&function)
        .expect_err("blocking foreign waits must declare native-safe");
    assert!(
        error
            .to_string()
            .contains("blocking Foreign calls must declare a native-safe transition")
    );
}

#[test]
fn foreign_call_planning_preserves_direct_and_indirect_targets() {
    let direct = plan_foreign_calls(
        &lower_mir_to_lir(&foreign_direct_function()).expect("lowering should succeed"),
    )
    .expect("planning should succeed");
    assert_eq!(direct.len(), 1);
    assert_eq!(direct[0].entrypoint, ForeignCallEntrypoint::Direct);
    assert_eq!(direct[0].target, ForeignCallTarget::ForeignFunction(601));
    assert_eq!(direct[0].host_wait, None);

    let indirect = plan_foreign_calls(
        &lower_mir_to_lir(&foreign_indirect_function()).expect("lowering should succeed"),
    )
    .expect("planning should succeed");
    assert_eq!(indirect.len(), 1);
    assert_eq!(indirect[0].entrypoint, ForeignCallEntrypoint::Indirect);
    assert_eq!(
        indirect[0].target,
        ForeignCallTarget::Indirect(ValueId::new(1))
    );
    assert_eq!(indirect[0].host_wait, None);
}

#[test]
fn foreign_call_planning_preserves_explicit_wait_metadata() {
    let lowered = lower_mir_to_lir(&blocking_foreign_function()).expect("lowering should succeed");
    let planned = plan_foreign_calls(&lowered).expect("planning should succeed");
    assert_eq!(planned.len(), 1);
    assert_eq!(planned[0].target, ForeignCallTarget::ForeignFunction(602));
    assert_eq!(planned[0].host_wait, Some(blocking_foreign_wait_site()));
}

#[test]
fn foreign_call_lowering_preserves_arguments_and_results() {
    let direct = lower_foreign_calls(
        &lower_mir_to_lir(&foreign_direct_function()).expect("lowering should succeed"),
    )
    .expect("lowering should succeed");
    assert_eq!(direct.len(), 1);
    assert_eq!(direct[0].arguments, vec![ValueId::new(1)]);
    assert_eq!(direct[0].result, Some(ValueId::new(2)));
    assert_eq!(direct[0].target, ForeignCallTarget::ForeignFunction(601));
    assert_eq!(direct[0].host_wait, None);

    let indirect = lower_foreign_calls(
        &lower_mir_to_lir(&foreign_indirect_function()).expect("lowering should succeed"),
    )
    .expect("lowering should succeed");
    assert_eq!(indirect.len(), 1);
    assert_eq!(indirect[0].arguments, vec![ValueId::new(2)]);
    assert_eq!(indirect[0].result, Some(ValueId::new(3)));
    assert_eq!(
        indirect[0].target,
        ForeignCallTarget::Indirect(ValueId::new(1))
    );
    assert_eq!(indirect[0].host_wait, None);
}

#[test]
fn host_entry_adapter_planning_uses_foreign_callback_handle_scope_entry() {
    let managed = plan_host_entry_adapter(&host_entry_managed_direct_spec())
        .expect("managed host-entry planning should succeed");
    assert_eq!(
        managed.entrypoint,
        HostEntryEntrypoint::InvokeForeignCallbackManagedDirect
    );
    assert_eq!(managed.frame_kind, NativeFrameKind::ForeignCallback);
    assert_eq!(managed.scope_flags, HandleScopeFlags::FOREIGN_ENTRY);
    assert_eq!(managed.target, JsCallTarget::ManagedFunction(77));
    assert_eq!(managed.host_wait, None);

    let jit = plan_host_entry_adapter(&host_entry_jit_indirect_spec())
        .expect("JIT host-entry planning should succeed");
    assert_eq!(
        jit.entrypoint,
        HostEntryEntrypoint::InvokeForeignCallbackJitEntryIndirect
    );
    assert_eq!(jit.frame_kind, NativeFrameKind::ForeignCallback);
    assert_eq!(jit.scope_flags, HandleScopeFlags::FOREIGN_ENTRY);
    assert_eq!(jit.target, JsCallTarget::Indirect(ValueId::new(4)));
    assert_eq!(jit.host_wait, None);
}

#[test]
fn host_entry_adapter_planning_preserves_host_callback_wait_metadata() {
    let planned = plan_host_entry_adapter(&host_entry_waiting_callback_spec())
        .expect("host callback wait metadata should be accepted");
    assert_eq!(planned.target, JsCallTarget::ManagedFunction(91));
    assert_eq!(planned.host_wait, Some(host_callback_wait_site()));
}

#[test]
fn host_entry_adapter_planning_rejects_non_managed_non_jit_entry_pairs() {
    let error = plan_host_entry_adapter(&HostEntryAdapterSpec {
        helper_id: RuntimeHelperId::new(299),
        abi: CallAbi::Foreign,
        target: CallTarget::ForeignFunction(88),
        args: vec![ValueId::new(1)],
        result: None,
        host_wait: None,
    })
    .expect_err("host-entry adapters should reject unsupported ABI families");
    assert!(
        error
            .to_string()
            .contains("requires a Managed or JitEntry target pair")
    );
}

#[test]
fn host_entry_adapter_planning_rejects_non_callback_wait_metadata() {
    let error = plan_host_entry_adapter(&HostEntryAdapterSpec {
        helper_id: RuntimeHelperId::new(300),
        abi: CallAbi::Managed,
        target: CallTarget::ManagedFunction(77),
        args: vec![ValueId::new(1)],
        result: None,
        host_wait: Some(blocking_foreign_wait_site()),
    })
    .expect_err("host-entry adapters should reject non-callback wait metadata");
    assert!(
        error
            .to_string()
            .contains("requires HostCallback wait metadata")
    );
}

#[test]
fn runtime_helper_lowering_targets_handle_scope_entry_helpers() {
    let lowered = lower_mir_to_lir(&sample_function()).expect("lowering should succeed");
    let calls = lower_runtime_helper_calls(&lowered).expect("call lowering should succeed");
    assert_eq!(calls.len(), 1);

    let call = &calls[0];
    assert_eq!(
        call.origin,
        ts4::compiler::LoweringOrigin::instruction(BlockId::new(0), 4)
    );
    assert_eq!(call.helper_id, RuntimeHelperId::new(9));
    assert_eq!(
        call.entrypoint,
        RuntimeHelperEntrypoint::InvokeRuntimeHelper
    );
    assert_eq!(
        call.entry_helper_symbol(),
        "ts4::runtime::gc::handle_scope::invoke_runtime_helper"
    );
    assert_eq!(
        call.entry_helper_arguments(),
        [
            RuntimeHelperEntrypointArgument::RuntimeThreadState,
            RuntimeHelperEntrypointArgument::HelperId(RuntimeHelperId::new(9)),
        ]
    );
    assert!(call.entrypoint.requires_handle_scope());
    assert_eq!(call.frame_kind, Some(NativeFrameKind::RuntimeHelper));
    assert_eq!(call.scope_flags, HandleScopeFlags::NONE);
    assert_eq!(
        call.body_arguments,
        vec![
            RuntimeHelperBodyArgument::RuntimeThreadState,
            RuntimeHelperBodyArgument::Value(ValueId::new(3)),
            RuntimeHelperBodyArgument::Value(ValueId::new(2)),
        ]
    );
    assert_eq!(call.result, Some(ValueId::new(4)));
    assert_eq!(call.exception, ExceptionBehavior::Infallible);
    assert_eq!(call.allocation, AllocationBehavior::None);
    assert_eq!(call.safepoint, Some(SafepointId::new(2)));
}

#[test]
fn runtime_helper_lowering_preserves_no_safepoint_fast_helper_shape() {
    let lowered =
        lower_mir_to_lir(&runtime_no_safepoint_function()).expect("lowering should succeed");
    let calls = lower_runtime_helper_calls(&lowered).expect("call lowering should succeed");
    assert_eq!(calls.len(), 1);

    let call = &calls[0];
    assert_eq!(call.helper_id, RuntimeHelperId::new(33));
    assert_eq!(
        call.entrypoint,
        RuntimeHelperEntrypoint::InvokeNoSafepointRuntimeHelper
    );
    assert_eq!(
        call.entry_helper_symbol(),
        "ts4::runtime::gc::handle_scope::invoke_no_safepoint_runtime_helper"
    );
    assert_eq!(
        call.entry_helper_arguments(),
        [
            RuntimeHelperEntrypointArgument::RuntimeThreadState,
            RuntimeHelperEntrypointArgument::HelperId(RuntimeHelperId::new(33)),
        ]
    );
    assert!(!call.entrypoint.requires_handle_scope());
    assert_eq!(call.frame_kind, None);
    assert_eq!(call.scope_flags, HandleScopeFlags::NONE);
    assert_eq!(
        call.body_arguments,
        vec![
            RuntimeHelperBodyArgument::RuntimeThreadState,
            RuntimeHelperBodyArgument::Value(ValueId::new(1)),
        ]
    );
    assert_eq!(call.result, Some(ValueId::new(2)));
    assert_eq!(call.exception, ExceptionBehavior::Infallible);
    assert_eq!(call.allocation, AllocationBehavior::None);
    assert_eq!(call.safepoint, None);
}

#[test]
fn compiler_can_emit_aot_stack_map_images_from_lir_layouts() {
    let lowered = lower_mir_to_lir(&sample_function()).expect("lowering should succeed");
    let layout = sample_aot_function_layout();

    let spec = build_aot_image_spec(
        55,
        0x1000,
        &[AotImageFunction {
            function: &lowered,
            layout: &layout,
        }],
    )
    .expect("stack-map spec should validate");
    assert_eq!(spec.functions.len(), 1);
    assert_eq!(spec.functions[0].safepoints.len(), 3);

    let emitted = emit_aot_image(
        55,
        0x1000,
        &[AotImageFunction {
            function: &lowered,
            layout: &layout,
        }],
    )
    .expect("stack-map emission should succeed");
    let decoded = AotImageBuilder::decode(&emitted).expect("emitted image should decode");
    assert_eq!(decoded.image().code_ranges[0].function_id, 7001);
    assert_eq!(decoded.image().safepoints.len(), 3);
    assert_eq!(decoded.image().safepoints[0].safepoint_id, 1);
    assert_eq!(decoded.image().safepoints[1].safepoint_id, 2);
    assert_eq!(decoded.image().safepoints[2].safepoint_id, 3);
}

#[test]
fn prepared_aot_images_publish_compiler_layouts_into_the_runtime_registry() {
    let lowered = lower_mir_to_lir(&sample_function()).expect("lowering should succeed");
    let layout = sample_aot_function_layout();

    let prepared = prepare_aot_image(
        58,
        0x4000,
        &[AotImageFunction {
            function: &lowered,
            layout: &layout,
        }],
    )
    .expect("prepared image should validate and emit");

    assert_eq!(prepared.spec().functions.len(), 1);
    assert_eq!(prepared.normalized().image().safepoints.len(), 3);
    let decoded = AotImageBuilder::decode(prepared.emitted()).expect("emitted image should decode");
    assert_eq!(
        decoded.image().code_ranges,
        prepared.normalized().image().code_ranges
    );
    assert_eq!(
        decoded.image().safepoints,
        prepared.normalized().image().safepoints
    );
    assert_eq!(
        decoded.image().debug_records,
        prepared.normalized().image().debug_records
    );
    assert_eq!(
        decoded
            .unwind_records()
            .expect("decoded image should expose unwind records"),
        prepared
            .normalized()
            .unwind_records()
            .expect("prepared image should expose unwind records")
    );
    assert_eq!(prepared.normalized().image().debug_records.len(), 1);
    assert_eq!(
        prepared.normalized().image().debug_records[0].debug_record_id,
        12001
    );
    assert_eq!(
        prepared
            .normalized()
            .unwind_records()
            .expect("prepared image should expose unwind records")
            .len(),
        1
    );
    assert!(prepared.normalized().image().unwind_image.is_some());

    let registry = AotImageRegistry::new();
    let published = prepared
        .publish(&registry)
        .expect("prepared image should publish");
    assert_eq!(registry.active_count(), 1);

    let lookup = registry.lookup(0x4000 + 36);
    assert!(lookup.is_hit());
    assert!(Arc::ptr_eq(
        lookup.image.as_ref().expect("lookup should retain image"),
        &published
    ));
    assert_eq!(
        lookup
            .code_range()
            .expect("lookup should resolve range")
            .function_id,
        7001
    );
    assert_eq!(
        lookup
            .safepoint()
            .expect("lookup should resolve safepoint")
            .safepoint_id,
        2
    );
}

#[test]
fn prepared_aot_images_can_derive_inline_debug_records_from_mir_origin_offsets() {
    let argument = ValueId::new(1);
    let call_result = ValueId::new(2);
    let callee_argument = ValueId::new(10);
    let one = ValueId::new(11);
    let sum = ValueId::new(12);
    let call_debug = debug_site("debug_inline_caller", 6301, 30, 5);
    let inline_frame = InlineCallFrame::new(call_debug.frame.clone(), call_debug.location);

    let caller = MirFunction {
        name: "debug_inline_caller".to_string(),
        entry: BlockId::new(0),
        environment: EnvironmentContract::default(),
        blocks: vec![MirBlock::new(
            BlockId::new(0),
            vec![
                MirInstruction::new(
                    Some(argument),
                    MirInstructionKind::LoadArgument { index: 0 },
                    EffectBundle::default(),
                ),
                MirInstruction::new(
                    Some(call_result),
                    MirInstructionKind::Call {
                        target: CallTarget::ManagedFunction(71),
                        abi: CallAbi::Managed,
                        args: vec![argument],
                        host_wait: None,
                    },
                    EffectBundle::default().with_safepoint(SafepointBehavior::Call),
                )
                .with_debug_site(call_debug.clone()),
            ],
            MirTerminator::new(
                MirTerminatorKind::Return {
                    value: Some(call_result),
                },
                EffectBundle::default(),
            )
            .with_debug_site(call_debug),
        )],
    };

    let callee = MirFunction {
        name: "debug_inline_callee".to_string(),
        entry: BlockId::new(0),
        environment: EnvironmentContract::default(),
        blocks: vec![MirBlock::new(
            BlockId::new(0),
            vec![
                MirInstruction::new(
                    Some(callee_argument),
                    MirInstructionKind::LoadArgument { index: 0 },
                    EffectBundle::default(),
                )
                .with_debug_site(debug_site("debug_inline_callee", 6202, 5, 2)),
                MirInstruction::new(
                    Some(one),
                    MirInstructionKind::ConstantI32(1),
                    EffectBundle::default(),
                )
                .with_debug_site(debug_site("debug_inline_callee", 6202, 5, 7)),
                MirInstruction::new(
                    Some(sum),
                    MirInstructionKind::BinaryI32 {
                        op: I32BinaryOp::Add,
                        lhs: callee_argument,
                        rhs: one,
                    },
                    EffectBundle::default(),
                )
                .with_debug_site(debug_site("debug_inline_callee", 6202, 6, 11)),
            ],
            MirTerminator::new(
                MirTerminatorKind::Return { value: Some(sum) },
                EffectBundle::default(),
            )
            .with_debug_site(debug_site("debug_inline_callee", 6202, 7, 3)),
        )],
    };

    let optimized = optimize_mir_with_managed_inlining(
        &caller,
        &BTreeMap::from([(71, callee)]),
        MirInliningConfig::default(),
    )
    .expect("optimizer should inline the callee");
    let lowered = lower_mir_to_lir(&optimized.function).expect("optimized MIR should lower");
    let block = &optimized.function.blocks[0];
    let poll_index = block
        .instructions
        .iter()
        .position(|instruction| instruction.effects.safepoint == SafepointBehavior::ExplicitPoll)
        .expect("inlined call should preserve an explicit poll");
    let constant_index = block
        .instructions
        .iter()
        .position(|instruction| matches!(instruction.kind, MirInstructionKind::ConstantI32(1)))
        .expect("inlined constant should remain");
    let add_index = block
        .instructions
        .iter()
        .position(|instruction| matches!(instruction.kind, MirInstructionKind::BinaryI32 { .. }))
        .expect("inlined add should remain");

    let layout = derive_aot_function_layout(
        &lowered,
        &AotFunctionLayoutSeed {
            function_id: 7301,
            begin_offset: 0,
            end_offset: 32,
            unwind_record_id: 9301,
            unwind: unwind_record(9301),
            debug_record: debug_record(
                7301,
                12301,
                0,
                "tests/debug_inline_caller.ts",
                "debug_inline_caller",
                30,
            ),
            safepoints: vec![AotSafepointLayoutSeed {
                id: SafepointId::new(1),
                code_offset: 0,
                frame_size: 16,
                values: vec![StackMapValueLocation {
                    value: ValueId::new(1),
                    location_kind: StackMapLocationKind::Register,
                    root_kind_override: None,
                    register_id: 3,
                    offset_or_index: 0,
                    flags: 0,
                }],
            }],
        },
    )
    .expect("layout seed should match the lowered poll");
    let known_records = vec![debug_record(
        7102,
        6202,
        0,
        "tests/debug_inline_callee.ts",
        "debug_inline_callee",
        4,
    )];
    let origin_offsets = vec![
        DebugOriginCodeOffset::new(LoweringOrigin::instruction(BlockId::new(0), poll_index), 0),
        DebugOriginCodeOffset::new(
            LoweringOrigin::instruction(BlockId::new(0), constant_index),
            4,
        ),
        DebugOriginCodeOffset::new(LoweringOrigin::instruction(BlockId::new(0), add_index), 8),
    ];

    let prepared = prepare_aot_image_with_mir_debug(
        79,
        0x7000,
        &[AotImageFunction {
            function: &lowered,
            layout: &layout,
        }],
        &[MirDebugRecordDerivation::new(
            7301,
            &optimized.function,
            origin_offsets.as_slice(),
        )],
        known_records.as_slice(),
    )
    .expect("prepared image should derive compiler debug metadata");
    let record = &prepared.normalized().image().debug_records[0];
    assert_eq!(record.debug_record_id, 12301);
    assert_eq!(record.locations.len(), 3);
    assert_eq!(record.locations[0], CodeDebugLocation::new(0, 30, 5));
    assert_eq!(
        record.locations[1]
            .frame
            .as_ref()
            .map(|frame| frame.function_name.as_str()),
        Some("debug_inline_callee")
    );
    assert_eq!(
        record.locations[1]
            .inline_frames
            .first()
            .map(|frame| frame.frame.function_name.as_str()),
        Some("debug_inline_caller")
    );
    assert_eq!(
        record.locations[2]
            .inline_frames
            .first()
            .map(|frame| (frame.line, frame.column)),
        Some((30, 5))
    );

    let emitted = emit_aot_image_with_mir_debug(
        79,
        0x7000,
        &[AotImageFunction {
            function: &lowered,
            layout: &layout,
        }],
        &[MirDebugRecordDerivation::new(
            7301,
            &optimized.function,
            origin_offsets.as_slice(),
        )],
        known_records.as_slice(),
    )
    .expect("emitted image should carry derived debug metadata");
    let decoded = AotImageBuilder::decode(&emitted).expect("emitted image should decode");
    assert_eq!(
        decoded.image().debug_records,
        prepared.normalized().image().debug_records
    );
    assert_eq!(
        block.instructions[constant_index].debug_site,
        Some(debug_site("debug_inline_callee", 6202, 5, 7).with_inline_frame(inline_frame.clone()))
    );
    assert_eq!(
        block.instructions[add_index].debug_site,
        Some(debug_site("debug_inline_callee", 6202, 6, 11).with_inline_frame(inline_frame))
    );
}

#[test]
fn installed_aot_images_publish_against_installed_text_section_bases() {
    let lowered = lower_mir_to_lir(&sample_function()).expect("lowering should succeed");
    let layout = sample_aot_function_layout();
    let registry = AotImageRegistry::new();
    let text_bytes = (0..96u8).collect::<Vec<_>>();

    let installed = install_aot_image(
        59,
        MachineCodeSection::with_alignment(text_bytes.clone(), 64)
            .expect("section alignment should validate"),
        &[AotImageFunction {
            function: &lowered,
            layout: &layout,
        }],
        &registry,
    )
    .expect("installed image should publish");

    assert_eq!(registry.active_count(), 1);
    assert_eq!(installed.text_section().bytes(), text_bytes.as_slice());
    assert_eq!(installed.text_section().base_address() % 64, 0);
    assert_eq!(
        installed.published().image().code_base,
        installed.text_section().base_address()
    );
    assert_eq!(
        installed.published().image().code_limit,
        installed.text_section().base_address() + installed.text_section().len()
    );
    assert_eq!(
        installed.function_entry(7001),
        Some(installed.text_section().base_address())
    );
    assert_eq!(installed.functions().len(), 1);
    assert_eq!(
        installed.functions()[0].entry_address,
        installed.text_section().base_address()
    );

    let lookup = registry.lookup(installed.function_entry(7001).expect("entrypoint exists") + 36);
    assert!(lookup.is_hit());
    assert!(Arc::ptr_eq(
        lookup
            .image
            .as_ref()
            .expect("lookup should keep the image alive"),
        installed.published()
    ));
    assert_eq!(
        lookup
            .safepoint()
            .expect("lookup should resolve safepoint")
            .safepoint_id,
        2
    );
}

#[test]
fn installed_aot_images_reject_text_sections_shorter_than_compiled_ranges() {
    let lowered = lower_mir_to_lir(&sample_function()).expect("lowering should succeed");
    let layout = sample_aot_function_layout();
    let registry = AotImageRegistry::new();

    let error = install_aot_image(
        60,
        MachineCodeSection::new(vec![0x90; 64]).expect("non-empty section should validate"),
        &[AotImageFunction {
            function: &lowered,
            layout: &layout,
        }],
        &registry,
    )
    .expect_err("installation should reject undersized text sections");
    assert!(
        error
            .to_string()
            .contains("function 7001 end offset 96 exceeds installed text section length 64")
    );
}

#[test]
fn installed_jit_fragments_publish_single_fragment_entries() {
    let lowered = lower_mir_to_lir(&managed_direct_function()).expect("lowering should succeed");
    let layout = sample_jit_fragment_layout();
    let registry = AotImageRegistry::new();
    let text_bytes = (0..96u8).collect::<Vec<_>>();

    let installed = install_jit_fragment(
        61,
        4101,
        MachineCodeSection::with_alignment(text_bytes.clone(), 32)
            .expect("section alignment should validate"),
        AotImageFunction {
            function: &lowered,
            layout: &layout,
        },
        &registry,
    )
    .expect("installed fragment should publish");

    assert_eq!(registry.active_count(), 1);
    assert_eq!(installed.fragment_id(), 4101);
    assert_eq!(installed.text_section().bytes(), text_bytes.as_slice());
    assert_eq!(installed.text_section().base_address() % 32, 0);
    assert_eq!(installed.function().function_id, 8801);
    assert_eq!(installed.function().begin_offset, 16);
    assert_eq!(
        installed.entry_address(),
        installed.text_section().base_address() + 16
    );
    assert_eq!(
        installed.published().image().code_base,
        installed.text_section().base_address()
    );

    let lookup = registry.lookup(installed.entry_address() + 8);
    assert!(lookup.is_hit());
    assert_eq!(
        lookup
            .code_range()
            .expect("lookup should resolve the fragment range")
            .function_id,
        8801
    );
    assert_eq!(
        lookup
            .safepoint()
            .expect("lookup should resolve the fragment safepoint")
            .safepoint_id,
        1
    );
}

#[test]
fn machine_code_sections_require_power_of_two_alignment() {
    let error = MachineCodeSection::with_alignment(vec![0x90; 32], 24)
        .expect_err("non-power-of-two alignments should be rejected");
    assert!(
        error
            .to_string()
            .contains("machine-code section alignment must be a non-zero power of two")
    );
}

#[test]
fn machine_code_sections_validate_relocation_ranges_and_duplicates() {
    let range_error = MachineCodeSection::with_relocations(
        vec![0x90; 16],
        16,
        vec![MachineCodeRelocation {
            offset: 12,
            kind: MachineCodeRelocationKind::Absolute64,
            target: MachineCodeRelocationTarget::LocalFunction(1),
            addend: 0,
        }],
    )
    .expect_err("out-of-bounds relocations should be rejected");
    assert!(
        range_error.to_string().contains(
            "relocation at offset 12 with width 8 exceeds machine-code section length 16"
        )
    );

    let duplicate_error = MachineCodeSection::with_relocations(
        vec![0x90; 16],
        16,
        vec![
            MachineCodeRelocation {
                offset: 4,
                kind: MachineCodeRelocationKind::PcRelative32,
                target: MachineCodeRelocationTarget::LocalFunction(1),
                addend: 0,
            },
            MachineCodeRelocation {
                offset: 4,
                kind: MachineCodeRelocationKind::Absolute64,
                target: MachineCodeRelocationTarget::AotFunction(7),
                addend: 0,
            },
        ],
    )
    .expect_err("duplicate relocation sites should be rejected");
    assert!(
        duplicate_error
            .to_string()
            .contains("multiple relocations target byte offset 4")
    );
}

#[test]
fn installed_aot_images_seal_machine_code_sections_before_publication() {
    let lowered = lower_mir_to_lir(&sample_function()).expect("lowering should succeed");
    let layout = sample_aot_function_layout();
    let registry = AotImageRegistry::new();
    let installed = install_aot_image(
        74,
        MachineCodeSection::with_alignment(vec![0x90; 96], 32)
            .expect("section alignment should validate"),
        &[AotImageFunction {
            function: &lowered,
            layout: &layout,
        }],
        &registry,
    )
    .expect("installed image should publish");

    assert!(!installed.text_section().is_writable());
    assert!(installed.text_section().is_executable());
}

#[test]
fn installed_linked_aot_images_apply_local_and_external_relocations() {
    let external_lowered = lower_mir_to_lir(&sample_function()).expect("lowering should succeed");
    let external_layout = sample_aot_function_layout();
    let external_registry = AotImageRegistry::new();
    let external_installed = install_aot_image(
        75,
        MachineCodeSection::with_alignment(vec![0x90; 96], 16)
            .expect("section alignment should validate"),
        &[AotImageFunction {
            function: &external_lowered,
            layout: &external_layout,
        }],
        &external_registry,
    )
    .expect("external image should publish");
    let external_entry = external_installed
        .function_entry(7001)
        .expect("external function should have an entrypoint");

    let mut symbols = CodeSymbolRegistry::default();
    symbols
        .insert_aot_image(external_installed)
        .expect("external symbol should register");

    let caller_lowered =
        lower_mir_to_lir(&managed_direct_function()).expect("lowering should succeed");
    let local_target_lowered =
        lower_mir_to_lir(&managed_direct_function()).expect("lowering should succeed");
    let caller_layout = single_call_layout_at(9201, 0, 32, vec![]);
    let local_target_layout = single_call_layout_at(9202, 32, 32, vec![]);
    let linked_registry = AotImageRegistry::new();
    let linked = install_linked_aot_image(
        76,
        MachineCodeSection::with_relocations(
            vec![0; 64],
            16,
            vec![
                MachineCodeRelocation {
                    offset: 8,
                    kind: MachineCodeRelocationKind::Absolute64,
                    target: MachineCodeRelocationTarget::AotFunction(7001),
                    addend: 16,
                },
                MachineCodeRelocation {
                    offset: 24,
                    kind: MachineCodeRelocationKind::PcRelative32,
                    target: MachineCodeRelocationTarget::LocalFunction(9202),
                    addend: 0,
                },
            ],
        )
        .expect("relocations should validate"),
        &[
            AotImageFunction {
                function: &caller_lowered,
                layout: &caller_layout,
            },
            AotImageFunction {
                function: &local_target_lowered,
                layout: &local_target_layout,
            },
        ],
        &linked_registry,
        &symbols,
    )
    .expect("linked image should install");

    assert!(!linked.text_section().is_writable());
    assert!(linked.text_section().is_executable());
    assert_eq!(linked.text_section().relocations().len(), 2);
    assert_eq!(
        read_u64_le(linked.text_section().bytes(), 8),
        u64::try_from(external_entry + 16).expect("entry address should fit in u64")
    );
    let patch_base = linked.text_section().base_address() + 24 + 4;
    let local_target_entry = linked
        .function_entry(9202)
        .expect("local relocation target should have an entrypoint");
    let expected_delta = i32::try_from(local_target_entry as i64 - patch_base as i64)
        .expect("local pc-relative delta should fit in i32");
    assert_eq!(
        read_i32_le(linked.text_section().bytes(), 24),
        expected_delta
    );
}

#[test]
fn installed_linked_aot_images_apply_runtime_and_metadata_relocations() {
    let external_lowered = lower_mir_to_lir(&sample_function()).expect("lowering should succeed");
    let external_layout = sample_aot_function_layout();
    let external_registry = AotImageRegistry::new();
    let external_installed = install_aot_image(
        176,
        MachineCodeSection::with_alignment(vec![0x90; 96], 16)
            .expect("section alignment should validate"),
        &[AotImageFunction {
            function: &external_lowered,
            layout: &external_layout,
        }],
        &external_registry,
    )
    .expect("external image should publish");
    let external_entry = external_installed
        .function_entry(7001)
        .expect("external function should have an entrypoint");

    let mut code_symbols = CodeSymbolRegistry::default();
    code_symbols
        .insert_aot_image(external_installed)
        .expect("external symbol should register");

    let runtime_symbol = RuntimeSymbolTarget::RuntimeHelper {
        entrypoint: RuntimeHelperEntrypoint::InvokeRuntimeHelper,
        helper_id: None,
    };
    let runtime_address = external_entry + 0x100;
    let foreign_address = external_entry + 0x200;
    let unwind_address = external_entry + 0x300;
    let debug_address = external_entry + 0x400;
    let resolver = SyntheticLinkResolver::default()
        .with_code_symbols(&code_symbols)
        .with_runtime_symbol(runtime_symbol, runtime_address)
        .with_foreign_function(41, foreign_address)
        .with_unwind_record(9001, unwind_address)
        .with_debug_record(12001, debug_address);

    let caller_lowered =
        lower_mir_to_lir(&managed_direct_function()).expect("lowering should succeed");
    let caller_layout = single_call_layout_at(9701, 0, 32, vec![]);
    let linked_registry = AotImageRegistry::new();
    let linked = install_linked_aot_image(
        177,
        MachineCodeSection::with_relocations(
            vec![0; 64],
            16,
            vec![
                MachineCodeRelocation {
                    offset: 0,
                    kind: MachineCodeRelocationKind::Absolute64,
                    target: MachineCodeRelocationTarget::RuntimeSymbol(runtime_symbol),
                    addend: 4,
                },
                MachineCodeRelocation {
                    offset: 8,
                    kind: MachineCodeRelocationKind::Absolute64,
                    target: MachineCodeRelocationTarget::ForeignFunction(41),
                    addend: 12,
                },
                MachineCodeRelocation {
                    offset: 16,
                    kind: MachineCodeRelocationKind::Absolute64,
                    target: MachineCodeRelocationTarget::UnwindRecord(9001),
                    addend: 0,
                },
                MachineCodeRelocation {
                    offset: 24,
                    kind: MachineCodeRelocationKind::PcRelative32,
                    target: MachineCodeRelocationTarget::DebugRecord(12001),
                    addend: 8,
                },
                MachineCodeRelocation {
                    offset: 32,
                    kind: MachineCodeRelocationKind::Absolute64,
                    target: MachineCodeRelocationTarget::AotFunction(7001),
                    addend: 0,
                },
            ],
        )
        .expect("relocations should validate"),
        &[AotImageFunction {
            function: &caller_lowered,
            layout: &caller_layout,
        }],
        &linked_registry,
        &resolver,
    )
    .expect("linked image should install");

    assert_eq!(
        read_u64_le(linked.text_section().bytes(), 0),
        u64::try_from(runtime_address + 4).expect("runtime symbol address should fit in u64")
    );
    assert_eq!(
        read_u64_le(linked.text_section().bytes(), 8),
        u64::try_from(foreign_address + 12).expect("foreign symbol address should fit in u64")
    );
    assert_eq!(
        read_u64_le(linked.text_section().bytes(), 16),
        u64::try_from(unwind_address).expect("unwind record address should fit in u64")
    );
    let debug_patch_base = linked.text_section().base_address() + 24 + 4;
    let expected_debug_delta = i32::try_from((debug_address + 8) as i64 - debug_patch_base as i64)
        .expect("debug pc-relative delta should fit in i32");
    assert_eq!(
        read_i32_le(linked.text_section().bytes(), 24),
        expected_debug_delta
    );
    assert_eq!(
        read_u64_le(linked.text_section().bytes(), 32),
        u64::try_from(external_entry).expect("AOT function entry should fit in u64")
    );
}

#[test]
fn installed_aot_images_reject_external_relocations_without_a_resolver() {
    let lowered = lower_mir_to_lir(&managed_direct_function()).expect("lowering should succeed");
    let layout = single_call_layout_at(9301, 0, 32, vec![]);
    let registry = AotImageRegistry::new();
    let error = install_aot_image(
        77,
        MachineCodeSection::with_relocations(
            vec![0; 32],
            16,
            vec![MachineCodeRelocation {
                offset: 0,
                kind: MachineCodeRelocationKind::Absolute64,
                target: MachineCodeRelocationTarget::AotFunction(7001),
                addend: 0,
            }],
        )
        .expect("relocations should validate"),
        &[AotImageFunction {
            function: &lowered,
            layout: &layout,
        }],
        &registry,
    )
    .expect_err("external relocations should require an explicit resolver");
    assert!(error.to_string().contains(
        "relocation at offset 0 requires an external code resolver for AOT function 7001"
    ));
}

#[test]
fn installed_aot_images_reject_runtime_symbol_relocations_without_a_resolver() {
    let lowered = lower_mir_to_lir(&managed_direct_function()).expect("lowering should succeed");
    let layout = single_call_layout_at(9302, 0, 32, vec![]);
    let registry = AotImageRegistry::new();
    let error = install_aot_image(
        1770,
        MachineCodeSection::with_relocations(
            vec![0; 32],
            16,
            vec![MachineCodeRelocation {
                offset: 0,
                kind: MachineCodeRelocationKind::Absolute64,
                target: MachineCodeRelocationTarget::RuntimeSymbol(
                    RuntimeSymbolTarget::SafepointPoll(GeneratedSafepointPollKind::LoopBackedge),
                ),
                addend: 0,
            }],
        )
        .expect("relocations should validate"),
        &[AotImageFunction {
            function: &lowered,
            layout: &layout,
        }],
        &registry,
    )
    .expect_err("runtime-symbol relocations should require an explicit resolver");
    assert!(error.to_string().contains(
        "relocation at offset 0 requires an external code resolver for runtime symbol ts4.gc.poll.loop_backedge"
    ));
}

#[test]
fn jit_code_cache_installs_linked_fragments_using_external_symbol_resolvers() {
    let external_lowered = lower_mir_to_lir(&sample_function()).expect("lowering should succeed");
    let external_layout = sample_aot_function_layout();
    let external_registry = AotImageRegistry::new();
    let external_installed = install_aot_image(
        78,
        MachineCodeSection::with_alignment(vec![0x90; 96], 16)
            .expect("section alignment should validate"),
        &[AotImageFunction {
            function: &external_lowered,
            layout: &external_layout,
        }],
        &external_registry,
    )
    .expect("external image should publish");
    let external_entry = external_installed
        .function_entry(7001)
        .expect("external function should have an entrypoint");

    let mut symbols = CodeSymbolRegistry::default();
    symbols
        .insert_aot_image(external_installed)
        .expect("external symbol should register");

    let cache = JitCodeCache::new(JitCodeCacheConfig::unbounded());
    let key = sample_jit_key(6, 0x6666, JitOptimizationTier::Cold);
    let lowered = lower_mir_to_lir(&managed_direct_function()).expect("lowering should succeed");
    let layout = sample_jit_fragment_layout();
    let handle = cache
        .install_linked_fragment(
            key,
            79,
            4301,
            MachineCodeSection::with_relocations(
                vec![0xCC; 96],
                32,
                vec![MachineCodeRelocation {
                    offset: 20,
                    kind: MachineCodeRelocationKind::Absolute64,
                    target: MachineCodeRelocationTarget::AotFunction(7001),
                    addend: 8,
                }],
            )
            .expect("relocations should validate"),
            AotImageFunction {
                function: &lowered,
                layout: &layout,
            },
            &symbols,
        )
        .expect("linked fragment should install into the JIT cache");

    assert!(!handle.installed().text_section().is_writable());
    assert!(handle.installed().text_section().is_executable());
    assert_eq!(
        read_u64_le(handle.installed().text_section().bytes(), 20),
        u64::try_from(external_entry + 8).expect("entry address should fit in u64")
    );
    assert_eq!(cache.active_entry_count(), 1);
    assert_eq!(
        cache
            .resolve_fragment(4301)
            .map(|symbol| symbol.entry_address),
        Some(handle.entry_address())
    );
}

#[test]
fn jit_code_cache_installs_runtime_and_metadata_relocations() {
    let cache = JitCodeCache::new(JitCodeCacheConfig::unbounded());
    let key = sample_jit_key(16, 0xABCD, JitOptimizationTier::Cold);
    let external_lowered = lower_mir_to_lir(&sample_function()).expect("lowering should succeed");
    let external_layout = sample_aot_function_layout();
    let external_registry = AotImageRegistry::new();
    let external_installed = install_aot_image(
        178,
        MachineCodeSection::with_alignment(vec![0x90; 96], 16)
            .expect("section alignment should validate"),
        &[AotImageFunction {
            function: &external_lowered,
            layout: &external_layout,
        }],
        &external_registry,
    )
    .expect("external image should publish");
    let external_base = external_installed
        .function_entry(7001)
        .expect("external function should have an entrypoint");
    let resolver = SyntheticLinkResolver::default()
        .with_runtime_symbol(
            RuntimeSymbolTarget::WriteBarrier(WriteBarrierEntrypoint::InvokeSatbPreWriteSlowPath),
            external_base + 0x100,
        )
        .with_foreign_function(77, external_base + 0x200)
        .with_unwind_record(9901, external_base + 0x300)
        .with_debug_record(15001, external_base + 0x400);

    let lowered = lower_mir_to_lir(&managed_direct_function()).expect("lowering should succeed");
    let layout = sample_jit_fragment_layout();
    let handle = cache
        .install_linked_fragment(
            key,
            179,
            5301,
            MachineCodeSection::with_relocations(
                vec![0xCC; 96],
                32,
                vec![
                    MachineCodeRelocation {
                        offset: 12,
                        kind: MachineCodeRelocationKind::Absolute64,
                        target: MachineCodeRelocationTarget::RuntimeSymbol(
                            RuntimeSymbolTarget::WriteBarrier(
                                WriteBarrierEntrypoint::InvokeSatbPreWriteSlowPath,
                            ),
                        ),
                        addend: 16,
                    },
                    MachineCodeRelocation {
                        offset: 24,
                        kind: MachineCodeRelocationKind::Absolute64,
                        target: MachineCodeRelocationTarget::ForeignFunction(77),
                        addend: 0,
                    },
                    MachineCodeRelocation {
                        offset: 36,
                        kind: MachineCodeRelocationKind::Absolute64,
                        target: MachineCodeRelocationTarget::UnwindRecord(9901),
                        addend: 4,
                    },
                    MachineCodeRelocation {
                        offset: 52,
                        kind: MachineCodeRelocationKind::Absolute64,
                        target: MachineCodeRelocationTarget::DebugRecord(15001),
                        addend: 0,
                    },
                ],
            )
            .expect("relocations should validate"),
            AotImageFunction {
                function: &lowered,
                layout: &layout,
            },
            &resolver,
        )
        .expect("linked fragment should install into the JIT cache");

    assert_eq!(
        read_u64_le(handle.installed().text_section().bytes(), 12),
        u64::try_from(external_base + 0x110).expect("runtime symbol address should fit in u64")
    );
    assert_eq!(
        read_u64_le(handle.installed().text_section().bytes(), 24),
        u64::try_from(external_base + 0x200).expect("foreign symbol address should fit in u64")
    );
    assert_eq!(
        read_u64_le(handle.installed().text_section().bytes(), 36),
        u64::try_from(external_base + 0x304).expect("unwind record address should fit in u64")
    );
    assert_eq!(
        read_u64_le(handle.installed().text_section().bytes(), 52),
        u64::try_from(external_base + 0x400).expect("debug record address should fit in u64")
    );
}

#[test]
fn code_symbol_registry_resolves_aot_functions_and_jit_fragments() {
    let aot_lowered = lower_mir_to_lir(&sample_function()).expect("lowering should succeed");
    let aot_layout = sample_aot_function_layout();
    let aot_registry = AotImageRegistry::new();
    let aot_installed = install_aot_image(
        62,
        MachineCodeSection::with_alignment(vec![0x90; 96], 64)
            .expect("section alignment should validate"),
        &[AotImageFunction {
            function: &aot_lowered,
            layout: &aot_layout,
        }],
        &aot_registry,
    )
    .expect("installed image should publish");

    let jit_lowered =
        lower_mir_to_lir(&managed_direct_function()).expect("lowering should succeed");
    let jit_layout = sample_jit_fragment_layout();
    let jit_registry = AotImageRegistry::new();
    let jit_installed = install_jit_fragment(
        63,
        4102,
        MachineCodeSection::with_alignment(vec![0xCC; 96], 32)
            .expect("section alignment should validate"),
        AotImageFunction {
            function: &jit_lowered,
            layout: &jit_layout,
        },
        &jit_registry,
    )
    .expect("installed fragment should publish");

    let aot_image_id = aot_installed.published().image_id();
    let jit_image_id = jit_installed.published().image_id();
    let jit_entry = jit_installed.entry_address();

    let mut symbols = CodeSymbolRegistry::default();
    symbols
        .insert_aot_image(aot_installed)
        .expect("AOT symbols should register");
    symbols
        .insert_jit_fragment(jit_installed)
        .expect("JIT fragment symbol should register");

    assert_eq!(symbols.aot_image_count(), 1);
    assert_eq!(symbols.jit_fragment_count(), 1);

    let aot_symbol = symbols
        .resolve_aot_function(7001)
        .expect("AOT function should resolve");
    assert_eq!(aot_symbol.image_id, aot_image_id);
    assert_eq!(aot_symbol.begin_offset, 0);
    assert_eq!(aot_symbol.end_offset, 96);
    assert_eq!(aot_symbol.debug_record_id, 12001);
    assert_eq!(aot_symbol.unwind_record_id, 9001);

    let jit_symbol = symbols
        .resolve_jit_fragment(4102)
        .expect("JIT fragment should resolve");
    assert_eq!(jit_symbol.image_id, jit_image_id);
    assert_eq!(jit_symbol.fragment_id, 4102);
    assert_eq!(jit_symbol.function_id, 8801);
    assert_eq!(jit_symbol.entry_address, jit_entry);
    assert_eq!(jit_symbol.begin_offset, 16);
    assert_eq!(jit_symbol.end_offset, 80);
    assert_eq!(jit_symbol.debug_record_id, 15001);
    assert_eq!(jit_symbol.unwind_record_id, 9801);

    let aot_frame = symbols
        .symbolize_pc(aot_symbol.entry_address + 8)
        .expect("AOT entry pc should symbolize");
    assert_eq!(aot_frame.function_name, "scheduler_tick");
    assert_eq!(aot_frame.source_name, "tests/sample_aot.ts");
    assert_eq!(aot_frame.line, 31);
    assert_eq!(aot_frame.column, 3);
    assert_eq!(aot_frame.debug_record_id, 12001);

    let jit_frame = symbols
        .symbolize_pc(jit_entry + 8)
        .expect("JIT entry pc should symbolize");
    assert_eq!(jit_frame.function_name, "jit_fragment");
    assert_eq!(jit_frame.source_name, "eval://fragment-8801");
    assert_eq!(jit_frame.line, 41);
    assert_eq!(jit_frame.column, 3);
    assert_eq!(jit_frame.debug_record_id, 15001);

    assert!(symbols.remove_image(aot_image_id));
    assert!(symbols.resolve_aot_function(7001).is_none());
    assert_eq!(symbols.aot_image_count(), 0);

    let removed_fragment = symbols
        .remove_jit_fragment(4102)
        .expect("JIT fragment should remove");
    assert_eq!(removed_fragment.fragment_id(), 4102);
    assert!(symbols.resolve_jit_fragment(4102).is_none());
    assert_eq!(symbols.jit_fragment_count(), 0);
}

#[test]
fn code_symbol_registry_rejects_duplicate_function_and_fragment_ids() {
    let first_aot_lowered = lower_mir_to_lir(&sample_function()).expect("lowering should succeed");
    let second_aot_lowered =
        lower_mir_to_lir(&sample_function()).expect("lowering should succeed");
    let aot_layout = sample_aot_function_layout();
    let first_aot_registry = AotImageRegistry::new();
    let second_aot_registry = AotImageRegistry::new();
    let first_image = install_aot_image(
        64,
        MachineCodeSection::with_alignment(vec![0x90; 96], 64)
            .expect("section alignment should validate"),
        &[AotImageFunction {
            function: &first_aot_lowered,
            layout: &aot_layout,
        }],
        &first_aot_registry,
    )
    .expect("first AOT image should install");
    let second_image = install_aot_image(
        65,
        MachineCodeSection::with_alignment(vec![0x91; 96], 64)
            .expect("section alignment should validate"),
        &[AotImageFunction {
            function: &second_aot_lowered,
            layout: &aot_layout,
        }],
        &second_aot_registry,
    )
    .expect("second AOT image should install");

    let jit_lowered =
        lower_mir_to_lir(&managed_direct_function()).expect("lowering should succeed");
    let jit_layout = sample_jit_fragment_layout();
    let first_jit_registry = AotImageRegistry::new();
    let second_jit_registry = AotImageRegistry::new();
    let first_fragment = install_jit_fragment(
        66,
        4103,
        MachineCodeSection::with_alignment(vec![0xCC; 96], 32)
            .expect("section alignment should validate"),
        AotImageFunction {
            function: &jit_lowered,
            layout: &jit_layout,
        },
        &first_jit_registry,
    )
    .expect("first fragment should install");
    let second_fragment = install_jit_fragment(
        67,
        4103,
        MachineCodeSection::with_alignment(vec![0xCD; 96], 32)
            .expect("section alignment should validate"),
        AotImageFunction {
            function: &jit_lowered,
            layout: &jit_layout,
        },
        &second_jit_registry,
    )
    .expect("second fragment should install");

    let mut symbols = CodeSymbolRegistry::default();
    symbols
        .insert_aot_image(first_image)
        .expect("first AOT image should register");
    let duplicate_function = symbols
        .insert_aot_image(second_image)
        .expect_err("duplicate AOT function ids must be rejected");
    assert!(
        duplicate_function
            .to_string()
            .contains("code symbol registry already contains AOT function 7001")
    );

    symbols
        .insert_jit_fragment(first_fragment)
        .expect("first fragment should register");
    let duplicate_fragment = symbols
        .insert_jit_fragment(second_fragment)
        .expect_err("duplicate JIT fragment ids must be rejected");
    assert!(
        duplicate_fragment
            .to_string()
            .contains("code symbol registry already contains JIT fragment 4103")
    );
}

#[test]
fn jit_code_cache_installs_semantic_entries_and_resolves_symbols() {
    let cache = JitCodeCache::new(JitCodeCacheConfig::unbounded());
    let key = sample_jit_key(1, 0xAA55, JitOptimizationTier::Cold);

    let handle = install_cached_fragment(&cache, key, 68, 4201);

    assert_eq!(cache.active_entry_count(), 1);
    assert_eq!(cache.active_code_bytes(), 96);
    assert_eq!(cache.active_image_count(), 1);
    assert_eq!(cache.retired_image_count(), 0);
    assert_eq!(
        cache
            .lookup(&key)
            .expect("key should resolve")
            .fragment_id(),
        4201
    );

    let symbol = cache
        .resolve_fragment(4201)
        .expect("fragment id should resolve");
    assert_eq!(symbol.image_id, handle.image_id());
    assert_eq!(symbol.function_id, 8801);
    assert_eq!(symbol.debug_record_id, 15001);
    assert_eq!(symbol.unwind_record_id, 9801);
    assert_eq!(symbol.entry_address, handle.entry_address());

    let lookup = cache.lookup_pc(handle.entry_address() + 8);
    assert!(lookup.is_hit());
    assert_eq!(
        lookup
            .safepoint()
            .expect("fragment lookup should resolve its safepoint")
            .safepoint_id,
        1
    );
    let symbolized = lookup
        .symbolized_frame()
        .expect("fragment lookup should resolve debug metadata");
    assert_eq!(symbolized.function_name, "jit_fragment");
    assert_eq!(symbolized.source_name, "eval://fragment-8801");
    assert_eq!(symbolized.line, 41);
    assert_eq!(symbolized.column, 3);
    assert_eq!(symbolized.debug_record_id, 15001);
}

#[test]
fn jit_code_cache_invalidation_targets_semantic_dimensions() {
    let cache = JitCodeCache::new(JitCodeCacheConfig::unbounded());
    let cold_key = sample_jit_key(2, 0x1111, JitOptimizationTier::Cold);
    let mut hot_key = sample_jit_key(2, 0x1111, JitOptimizationTier::Hot);
    hot_key.environment_shape_id = Some(88);
    hot_key.loader_id = Some(17);
    let alternate_key = sample_jit_key(3, 0x2222, JitOptimizationTier::Cold);

    install_cached_fragment(&cache, cold_key, 69, 4202);
    install_cached_fragment(&cache, hot_key, 70, 4203);
    install_cached_fragment(&cache, alternate_key, 71, 4204);

    assert_eq!(
        cache
            .invalidate(JitCacheInvalidation::OptimizationTier(
                JitOptimizationTier::Cold
            ))
            .expect("tier invalidation should succeed"),
        2
    );
    assert!(cache.lookup(&cold_key).is_none());
    assert!(cache.lookup(&alternate_key).is_none());
    assert!(cache.lookup(&hot_key).is_some());
    assert_eq!(cache.active_entry_count(), 1);

    assert_eq!(
        cache
            .invalidate(JitCacheInvalidation::Loader(17))
            .expect("loader invalidation should succeed"),
        1
    );
    assert!(cache.lookup(&hot_key).is_none());
    assert_eq!(cache.active_entry_count(), 0);
    assert_eq!(cache.active_image_count(), 0);
    assert_eq!(cache.retired_image_count(), 3);
}

#[test]
fn jit_code_cache_rejects_incompatible_metadata_and_ir_versions() {
    let cache = JitCodeCache::new(JitCodeCacheConfig::unbounded());

    let mut stale_metadata_key = sample_jit_key(12, 0xAAAA, JitOptimizationTier::Cold);
    stale_metadata_key.metadata_layout_version = CURRENT_METADATA_LAYOUT_VERSION + 1;
    let metadata_error = try_install_cached_fragment(&cache, stale_metadata_key, 90, 4310)
        .expect_err("mismatched metadata layout versions must be rejected before install");
    assert!(
        metadata_error
            .to_string()
            .contains("metadata layout version"),
        "expected metadata-layout mismatch error, got {metadata_error}"
    );

    let mut stale_ir_key = sample_jit_key(12, 0xBBBB, JitOptimizationTier::Cold);
    stale_ir_key.ir_compatibility_version = CURRENT_IR_COMPATIBILITY_VERSION + 1;
    let ir_error = try_install_cached_fragment(&cache, stale_ir_key, 91, 4311)
        .expect_err("mismatched IR compatibility versions must be rejected before install");
    assert!(
        ir_error.to_string().contains("IR compatibility version"),
        "expected IR-compatibility mismatch error, got {ir_error}"
    );

    assert_eq!(cache.active_entry_count(), 0);
    assert_eq!(cache.active_image_count(), 0);
}

#[test]
fn jit_code_cache_evicts_lru_entries_under_budget_while_handles_keep_code_alive() {
    let cache = JitCodeCache::new(JitCodeCacheConfig::new(128));
    let first_key = sample_jit_key(4, 0x3333, JitOptimizationTier::Cold);
    let second_key = sample_jit_key(4, 0x4444, JitOptimizationTier::Cold);

    let first = install_cached_fragment(&cache, first_key, 72, 4205);
    let second = install_cached_fragment(&cache, second_key, 73, 4206);

    assert!(cache.lookup(&first_key).is_none());
    assert_eq!(
        cache
            .lookup(&second_key)
            .expect("newest entry should remain active")
            .fragment_id(),
        4206
    );
    assert_eq!(cache.active_entry_count(), 1);
    assert_eq!(cache.active_image_count(), 2);
    assert_eq!(cache.retired_image_count(), 0);
    assert_eq!(cache.active_code_bytes(), 96);
    assert!(cache.lookup_pc(first.entry_address() + 8).is_hit());

    assert_eq!(first.fragment_id(), 4205);
    assert_eq!(first.installed().text_section().len(), 96);
    assert_eq!(first.installed().published().image_id(), 72);
    assert_eq!(second.installed().published().image_id(), 73);

    drop(first);
    assert_eq!(cache.active_image_count(), 1);
    assert_eq!(cache.retired_image_count(), 1);
    assert_eq!(cache.sweep_retired_images(), 1);
    assert_eq!(cache.retired_image_count(), 0);
}

#[test]
fn dynamic_function_objects_keep_invalidated_jit_images_alive() {
    let cache = JitCodeCache::new(JitCodeCacheConfig::unbounded());
    let key = sample_jit_key(7, 0x7777, JitOptimizationTier::Cold);
    let handle = install_cached_fragment(&cache, key, 80, 4302);
    let function = DynamicFunctionObject::new(
        handle.clone(),
        dynamic_code_origin(DynamicCodeKind::DirectEval, 7, 0x7777),
        None,
        None,
    );

    assert_eq!(function.origin().kind, DynamicCodeKind::DirectEval);
    assert_eq!(function.code_handle().fragment_id(), 4302);
    assert_eq!(cache.active_image_count(), 1);

    assert_eq!(
        cache
            .invalidate(JitCacheInvalidation::Realm(7))
            .expect("realm invalidation should succeed"),
        1
    );
    assert!(cache.lookup(&key).is_none());
    assert_eq!(cache.active_entry_count(), 0);
    assert_eq!(cache.active_image_count(), 1);
    assert_eq!(cache.retired_image_count(), 0);
    assert!(
        cache
            .lookup_pc(function.code_handle().entry_address() + 8)
            .is_hit()
    );

    drop(handle);
    assert_eq!(cache.active_image_count(), 1);
    drop(function);
    assert_eq!(cache.active_image_count(), 0);
    assert_eq!(cache.retired_image_count(), 1);
    assert_eq!(cache.sweep_retired_images(), 1);
}

#[test]
fn active_dynamic_code_frames_keep_function_and_module_images_live() {
    let cache = JitCodeCache::new(JitCodeCacheConfig::unbounded());
    let function_key = sample_jit_key(8, 0x8888, JitOptimizationTier::Cold);
    let module_key = sample_generated_module_key(8, 0x9999, 12, 55, JitOptimizationTier::Cold);

    let function = DynamicFunctionObject::new(
        install_cached_fragment(&cache, function_key, 81, 4303),
        dynamic_code_origin(DynamicCodeKind::DirectEval, 8, 0x8888),
        None,
        None,
    );
    let module = GeneratedModuleObject::new(
        install_cached_fragment(&cache, module_key, 82, 4304),
        dynamic_code_origin(DynamicCodeKind::GeneratedModule, 8, 0x9999),
        Some(12),
        Vec::new(),
        None,
        GeneratedModuleState::Evaluating,
    );

    let function_frame = function.enter_frame();
    let module_frame = module.enter_evaluation_frame();
    let function_entry = function.code_handle().entry_address();
    let module_entry = module.code_handle().entry_address();
    assert_eq!(function.active_frame_count(), 1);
    assert_eq!(module.active_frame_count(), 1);
    assert_eq!(function_frame.fragment_id(), 4303);
    assert_eq!(module_frame.fragment_id(), 4304);

    assert_eq!(
        cache
            .invalidate(JitCacheInvalidation::Realm(8))
            .expect("realm invalidation should retire both semantic entries"),
        2
    );
    assert_eq!(cache.active_entry_count(), 0);
    assert_eq!(cache.active_image_count(), 2);
    assert_eq!(cache.retired_image_count(), 0);

    drop(function);
    drop(module);
    assert_eq!(cache.active_image_count(), 2);
    assert!(cache.lookup_pc(function_entry + 8).is_hit());
    assert!(cache.lookup_pc(module_entry + 8).is_hit());

    drop(function_frame);
    assert_eq!(cache.active_image_count(), 1);
    assert_eq!(cache.retired_image_count(), 1);

    drop(module_frame);
    assert_eq!(cache.active_image_count(), 0);
    assert_eq!(cache.retired_image_count(), 2);
    assert_eq!(cache.sweep_retired_images(), 2);
}

#[test]
fn non_capturing_dynamic_function_kinds_keep_lexical_shape_out_of_object_identity() {
    let cache = JitCodeCache::new(JitCodeCacheConfig::unbounded());
    let indirect_key = sample_indirect_eval_key(11, 0xCDEF, JitOptimizationTier::Cold);
    let constructor_key =
        sample_function_constructor_key(11, 0xDEF0, 0xCAFE, JitOptimizationTier::Cold);

    let indirect = DynamicFunctionObject::new(
        install_cached_fragment(&cache, indirect_key, 86, 4308),
        dynamic_code_origin(DynamicCodeKind::IndirectEval, 11, 0xCDEF),
        None,
        None,
    );
    let constructor = DynamicFunctionObject::new(
        install_cached_fragment(&cache, constructor_key, 87, 4309),
        dynamic_code_origin(DynamicCodeKind::FunctionConstructor, 11, 0xDEF0),
        None,
        None,
    );

    assert_eq!(indirect.origin().kind, DynamicCodeKind::IndirectEval);
    assert_eq!(
        constructor.origin().kind,
        DynamicCodeKind::FunctionConstructor
    );
    assert_eq!(indirect.origin().lexical_shape_id, None);
    assert_eq!(constructor.origin().lexical_shape_id, None);

    let indirect_frame = indirect.enter_frame();
    let constructor_pin = constructor.pin_for_tooling(JitToolingPinKind::Debugger);
    assert_eq!(indirect.active_frame_count(), 1);
    assert_eq!(constructor.code_handle().tooling_pin_count(), 1);
    assert_eq!(constructor_pin.key().environment_shape_id, None);
    assert_eq!(
        constructor_pin.key().function_parameter_signature_hash,
        Some(0xCAFE)
    );
    assert!(
        constructor_pin
            .lookup_pc(constructor.code_handle().entry_address() + 8)
            .is_some()
    );

    drop(indirect_frame);
    drop(constructor_pin);
}

#[test]
fn dynamic_code_requests_derive_eval_and_constructor_semantic_identity() {
    let direct = DynamicCodeRequest::direct_eval(
        31,
        700,
        44,
        Some(9),
        0xAA01,
        DirectEvalSite::new("app.ts", 12, 7, 3),
    )
    .with_policy_flags(0x10)
    .with_strict_mode(false);
    let indirect = DynamicCodeRequest::indirect_eval(31, 700, Some(9), 0xAA02, 5);
    let constructor = DynamicCodeRequest::function_constructor(31, 700, Some(9), 0xAA03, 0x55AA, 7);

    let direct_origin = direct.origin();
    let direct_key = direct.semantic_key(JitOptimizationTier::Hot);
    let indirect_origin = indirect.origin();
    let indirect_key = indirect.semantic_key(JitOptimizationTier::Cold);
    let constructor_origin = constructor.origin();
    let constructor_key = constructor.semantic_key(JitOptimizationTier::Cold);

    assert_eq!(direct.kind(), DynamicCodeKind::DirectEval);
    assert_eq!(direct.display_name(), "eval@app.ts:12:7#3");
    assert_eq!(direct_origin.display_name, "eval@app.ts:12:7#3");
    assert_eq!(direct_origin.lexical_shape_id, Some(44));
    assert_eq!(direct_origin.global_shape_id, Some(9));
    assert_eq!(direct_origin.policy_flags, 0x10);
    assert_eq!(direct_key.parse_goal, JitParseGoal::Script);
    assert_eq!(direct_key.fragment_kind, JitFragmentKind::DirectEval);
    assert_eq!(direct_key.environment_shape_id, Some(44));
    assert_eq!(direct_key.global_shape_id, Some(9));
    assert!(!direct_key.strict_mode);
    assert_eq!(direct_key.optimization_tier, JitOptimizationTier::Hot);

    assert_eq!(indirect_origin.display_name, "indirect-eval@realm-31#5");
    assert_eq!(indirect_origin.lexical_shape_id, None);
    assert_eq!(indirect_key.parse_goal, JitParseGoal::Script);
    assert_eq!(indirect_key.fragment_kind, JitFragmentKind::IndirectEval);
    assert_eq!(indirect_key.environment_shape_id, None);
    assert_eq!(indirect_key.function_parameter_signature_hash, None);

    assert_eq!(constructor_origin.display_name, "Function@realm-31#7");
    assert_eq!(constructor_origin.lexical_shape_id, None);
    assert_eq!(
        constructor_key.parse_goal,
        JitParseGoal::FunctionConstructor
    );
    assert_eq!(
        constructor_key.fragment_kind,
        JitFragmentKind::FunctionConstructor
    );
    assert_eq!(constructor_key.environment_shape_id, None);
    assert_eq!(
        constructor_key.function_parameter_signature_hash,
        Some(0x55AA)
    );
}

#[test]
fn generated_module_requests_derive_loader_scoped_semantic_identity() {
    let request = DynamicCodeRequest::generated_module(
        32,
        701,
        Some(11),
        0xBB01,
        55,
        0xCCDD,
        Some("virtual/test.mjs".to_string()),
    )
    .with_policy_flags(0x20);
    let hash_named_request =
        DynamicCodeRequest::generated_module(32, 701, Some(11), 0xBB02, 56, 0xCCEE, None);

    let origin = request.origin();
    let key = request.semantic_key(JitOptimizationTier::Cold);
    let hash_named_origin = hash_named_request.origin();

    assert_eq!(origin.display_name, "generated-module:virtual/test.mjs");
    assert_eq!(origin.kind, DynamicCodeKind::GeneratedModule);
    assert_eq!(origin.lexical_shape_id, None);
    assert_eq!(origin.global_shape_id, Some(11));
    assert_eq!(origin.policy_flags, 0x20);
    assert_eq!(key.parse_goal, JitParseGoal::Module);
    assert_eq!(key.fragment_kind, JitFragmentKind::GeneratedModule);
    assert_eq!(key.loader_id, Some(55));
    assert_eq!(key.loader_conditions_hash, Some(0xCCDD));
    assert_eq!(key.environment_shape_id, None);
    assert_eq!(hash_named_origin.display_name, "generated-module:bb02");
}

#[test]
fn dynamic_frontend_direct_eval_resolves_ambient_bindings_and_lowers_environment_slots() {
    let request = DynamicCodeRequest::direct_eval(
        33,
        702,
        44,
        Some(9),
        0xCC01,
        DirectEvalSite::new("host.ts", 8, 3, 1),
    );
    let lexical_environment = DynamicLexicalEnvironment::new(
        44,
        vec![DynamicLexicalBinding::new(
            "counter",
            DeclarationKind::Let,
            CheckedType::Known(TrackedTypeSet::NUMBER),
            EnvironmentSlotId::new(0),
        )],
    );
    let program = prepare_dynamic_code_frontend(
        FileId::new(901),
        "counter = counter + 1;\ncounter;\n",
        &request,
        Some(lexical_environment),
    );

    assert!(
        program.parsed.lex_diagnostics.is_empty(),
        "{:#?}",
        program.parsed.lex_diagnostics
    );
    assert!(
        program.parsed.parse_diagnostics.is_empty(),
        "{:#?}",
        program.parsed.parse_diagnostics
    );
    assert!(
        program.bound.diagnostics.is_empty(),
        "{:#?}",
        program.bound.diagnostics
    );
    assert!(
        program.checked.diagnostics.is_empty(),
        "{:#?}",
        program.checked.diagnostics
    );
    assert!(
        program
            .bound
            .scope(program.bound.root_scope)
            .symbols
            .is_empty()
    );

    let counter = program
        .bound
        .resolve_symbol(program.bound.root_scope, "counter")
        .expect("direct eval should resolve ambient lexical bindings");
    let reference_types = program
        .checked
        .references_for_symbol(counter)
        .map(|reference| reference.ty.to_string())
        .collect::<Vec<_>>();
    assert_eq!(reference_types, vec!["number", "number", "number"]);

    let lowered = program
        .lower_to_hir(&[])
        .expect("direct eval should lower through environment slots");
    assert_eq!(
        lowered.hir.environment,
        EnvironmentContract {
            lexical_shape_id: Some(44),
            direct_eval_visible: true,
            cross_vthread_shared: false,
            lifted_slots: vec![EnvironmentSlotId::new(0)],
        }
    );
    let operations = &lowered.hir.blocks[0].operations;
    assert_eq!(
        operations
            .iter()
            .filter(|operation| matches!(
                operation.kind,
                HirOperationKind::LoadEnvironmentSlot { slot } if slot == EnvironmentSlotId::new(0)
            ))
            .count(),
        2
    );
    assert!(operations.iter().any(|operation| matches!(
        operation.kind,
        HirOperationKind::StoreEnvironmentSlot {
            slot,
            edge_kind: HeapEdgeKind::TaggedValue,
            ..
        } if slot == EnvironmentSlotId::new(0)
    )));

    let mir = lower_hir_to_mir(&lowered.hir)
        .expect("direct eval HIR should lower through materialized environments");
    assert!(
        mir.blocks[0]
            .instructions
            .iter()
            .any(|instruction| matches!(
                instruction.kind,
                MirInstructionKind::MaterializeEnvironment { shape_id: 44 }
            ))
    );
    assert!(
        mir.blocks[0]
            .instructions
            .iter()
            .any(|instruction| matches!(
                instruction.kind,
                MirInstructionKind::LoadLocation {
                    location: MemoryLocation::EnvironmentSlot(slot),
                    ..
                } if slot == EnvironmentSlotId::new(0)
            ))
    );
    assert!(
        mir.blocks[0]
            .instructions
            .iter()
            .any(|instruction| matches!(
                instruction.kind,
                MirInstructionKind::StoreLocation {
                    location: MemoryLocation::EnvironmentSlot(slot),
                    edge_kind: HeapEdgeKind::TaggedValue,
                    ..
                } if slot == EnvironmentSlotId::new(0)
            ))
    );
}

#[test]
fn dynamic_frontend_direct_eval_keeps_ambient_bindings_in_parent_scope_for_shadowing() {
    let request = DynamicCodeRequest::direct_eval(
        34,
        703,
        45,
        Some(9),
        0xCC02,
        DirectEvalSite::new("host.ts", 12, 5, 2),
    );
    let lexical_environment = DynamicLexicalEnvironment::new(
        45,
        vec![DynamicLexicalBinding::new(
            "counter",
            DeclarationKind::Let,
            CheckedType::Known(TrackedTypeSet::NUMBER),
            EnvironmentSlotId::new(0),
        )],
    );
    let program = prepare_dynamic_code_frontend(
        FileId::new(902),
        "let counter = 1;\ncounter;\n",
        &request,
        Some(lexical_environment),
    );

    assert!(
        program.bound.diagnostics.is_empty(),
        "{:#?}",
        program.bound.diagnostics
    );
    assert!(
        program.checked.diagnostics.is_empty(),
        "{:#?}",
        program.checked.diagnostics
    );

    let root_counter = program
        .bound
        .lookup_symbol(program.bound.root_scope, "counter")
        .expect("local declaration should bind in the direct-eval root scope");
    let ambient_scope = program
        .bound
        .scope(program.bound.root_scope)
        .parent
        .expect("direct-eval root should retain a parent lexical scope");
    let ambient_counter = program
        .bound
        .lookup_symbol(ambient_scope, "counter")
        .expect("ambient lexical binding should remain in the synthetic parent scope");
    assert_ne!(root_counter, ambient_counter);
    assert_eq!(
        program
            .checked
            .references_for_symbol(root_counter)
            .map(|reference| reference.ty.to_string())
            .collect::<Vec<_>>(),
        vec!["number"]
    );
    assert!(
        program
            .checked
            .references_for_symbol(ambient_counter)
            .next()
            .is_none()
    );

    let lowered = program
        .lower_to_hir(&[])
        .expect("local shadowing should lower without environment-slot access");
    assert!(
        !lowered.hir.blocks[0]
            .operations
            .iter()
            .any(|operation| matches!(
                operation.kind,
                HirOperationKind::LoadEnvironmentSlot { .. }
                    | HirOperationKind::StoreEnvironmentSlot { .. }
            ))
    );
}

#[test]
fn dynamic_frontend_direct_eval_keeps_type_only_ambient_metadata_out_of_runtime_slots() {
    let request = DynamicCodeRequest::direct_eval(
        35,
        704,
        46,
        Some(9),
        0xCC03,
        DirectEvalSite::new("host.ts", 20, 7, 3),
    );
    let lexical_environment = DynamicLexicalEnvironment::new(
        46,
        vec![
            DynamicLexicalBinding::new(
                "counter",
                DeclarationKind::Let,
                CheckedType::Known(TrackedTypeSet::NUMBER),
                EnvironmentSlotId::new(0),
            ),
            DynamicLexicalBinding::type_only(
                "CounterAlias",
                DeclarationKind::TypeAlias,
                CheckedType::Known(TrackedTypeSet::NUMBER),
            ),
        ],
    );
    let program = prepare_dynamic_code_frontend(
        FileId::new(903),
        "let next: CounterAlias = counter + 1;\ncounter = next;\n",
        &request,
        Some(lexical_environment),
    );

    assert!(
        program.bound.diagnostics.is_empty(),
        "{:#?}",
        program.bound.diagnostics
    );
    assert!(
        program.checked.diagnostics.is_empty(),
        "{:#?}",
        program.checked.diagnostics
    );

    let counter_alias = program
        .bound
        .resolve_symbol(program.bound.root_scope, "CounterAlias")
        .expect("direct eval should resolve ambient type-only bindings");
    assert_eq!(
        program.checked.declared_type(counter_alias),
        CheckedType::Known(TrackedTypeSet::NUMBER)
    );

    let lowered = program
        .lower_to_hir(&[])
        .expect("type-only direct-eval metadata should still lower");
    assert_eq!(
        lowered.hir.environment.lifted_slots,
        vec![EnvironmentSlotId::new(0)]
    );
    assert!(
        lowered.hir.blocks[0]
            .operations
            .iter()
            .filter(|operation| matches!(
                operation.kind,
                HirOperationKind::LoadEnvironmentSlot { slot }
                    if slot == EnvironmentSlotId::new(0)
            ))
            .count()
            >= 1
    );
}

#[test]
fn dynamic_frontend_function_constructor_parameters_bind_and_lower_as_arguments() {
    let request = DynamicCodeRequest::function_constructor(36, 705, Some(9), 0xCC04, 0xBEEF, 2);
    let parameters = vec![
        DynamicFunctionConstructorParameter::new("lhs", CheckedType::Known(TrackedTypeSet::NUMBER)),
        DynamicFunctionConstructorParameter::new("rhs", CheckedType::Known(TrackedTypeSet::NUMBER)),
    ];
    let program = prepare_dynamic_code_frontend_with_constructor_parameters(
        FileId::new(904),
        "console.log(lhs + rhs);\nreturn lhs + rhs;\n",
        &request,
        None,
        parameters.clone(),
    );

    assert_eq!(
        program.parsed.root.kind(),
        SyntaxNodeKind::FunctionConstructorBody
    );
    assert!(
        program.bound.diagnostics.is_empty(),
        "{:#?}",
        program.bound.diagnostics
    );
    assert!(
        program.checked.diagnostics.is_empty(),
        "{:#?}",
        program.checked.diagnostics
    );
    assert_eq!(
        program.function_constructor_parameters(),
        parameters.as_slice()
    );

    let lhs = program
        .bound
        .resolve_symbol(program.bound.root_scope, "lhs")
        .expect("constructor lhs parameter should bind in the root scope");
    let rhs = program
        .bound
        .resolve_symbol(program.bound.root_scope, "rhs")
        .expect("constructor rhs parameter should bind in the root scope");
    assert_eq!(
        program
            .checked
            .references_for_symbol(lhs)
            .map(|reference| reference.ty.to_string())
            .collect::<Vec<_>>(),
        vec!["number", "number"]
    );
    assert_eq!(
        program
            .checked
            .references_for_symbol(rhs)
            .map(|reference| reference.ty.to_string())
            .collect::<Vec<_>>(),
        vec!["number", "number"]
    );

    let lowered = program
        .lower_to_hir(&[])
        .expect("constructor parameters should lower as entry arguments");
    assert_eq!(lowered.hir.environment, EnvironmentContract::default());
    assert_eq!(
        lowered.hir.blocks[0]
            .operations
            .iter()
            .filter(|operation| matches!(operation.kind, HirOperationKind::LoadArgument { .. }))
            .count(),
        2
    );
    assert!(
        lowered.hir.blocks[0]
            .operations
            .iter()
            .all(|operation| !matches!(
                operation.kind,
                HirOperationKind::LoadEnvironmentSlot { .. }
                    | HirOperationKind::StoreEnvironmentSlot { .. }
            ))
    );

    let mir = lower_hir_to_mir(&lowered.hir)
        .expect("constructor argument loads should survive HIR -> MIR lowering");
    assert!(
        mir.blocks[0]
            .instructions
            .iter()
            .any(|instruction| matches!(
                instruction.kind,
                MirInstructionKind::LoadArgument { index: 0 }
            ))
    );
    assert!(
        mir.blocks[0]
            .instructions
            .iter()
            .any(|instruction| matches!(
                instruction.kind,
                MirInstructionKind::LoadArgument { index: 1 }
            ))
    );
}

#[test]
fn dynamic_frontend_direct_eval_uses_prepared_ambient_class_metadata_for_fast_member_lowering() {
    let ambient = prepare_ambient_declarations(&[AmbientDeclarationSource::script(
        FileId::new(940),
        "declare class Service {\n  value: number;\n  ping(value: number): number;\n}"
            .to_string(),
    )])
    .expect("ambient class metadata should prepare");
    let request = DynamicCodeRequest::direct_eval(
        37,
        706,
        48,
        Some(9),
        0xCC05,
        DirectEvalSite::new("host.ts", 24, 9, 4),
    );
    let lexical_environment = DynamicLexicalEnvironment::new(
        48,
        vec![DynamicLexicalBinding::new(
            "service",
            DeclarationKind::Let,
            CheckedType::Known(TrackedTypeSet::OBJECT),
            EnvironmentSlotId::new(0),
        )
        .with_declared_type_text("Service")],
    );
    let program = prepare_dynamic_code_frontend_with_prepared_ambient(
        FileId::new(941),
        "service.value;\nservice.ping(1);\n",
        &request,
        Some(lexical_environment),
        &ambient,
    );

    assert!(program.bound.diagnostics.is_empty(), "{:#?}", program.bound.diagnostics);
    assert!(
        program.checked.diagnostics.is_empty(),
        "{:#?}",
        program.checked.diagnostics
    );

    let service_symbol = program
        .bound
        .resolve_symbol(program.bound.root_scope, "Service")
        .expect("ambient class symbol should bind");
    let method_start = program
        .source
        .text()
        .find("service.ping")
        .expect("direct eval member call should exist");
    let method_span = program
        .source
        .span(method_start, method_start + "service.ping".len())
        .expect("direct eval member call span should resolve");
    let receiver_span = program
        .source
        .span(method_start, method_start + "service".len())
        .expect("direct eval receiver span should resolve");
    assert_eq!(
        program.checked.exact_receiver_type_for_span(receiver_span),
        Some(service_symbol)
    );
    assert!(program.checked.member_slot_evidence_for_span(method_span).any(|fact| {
        matches!(
            &fact.kind,
            CheckedMemberSlotEvidenceKind::ReceiverMethod {
                receiver_type,
                member_name,
                ..
            } if *receiver_type == service_symbol && member_name == "ping"
        )
    }));

    let lowered = program
        .lower_to_hir(&[
            FrontendMemberSlotBinding::property(
                service_symbol,
                "value",
                ReceiverPropertyProofKind::ClassDataProperty,
                ReceiverMethodSlotGuard::new(
                    141,
                    ReceiverMethodSlotGuardKind::ClassDataPropertySlot,
                ),
            ),
            FrontendMemberSlotBinding::new(
                service_symbol,
                "ping",
                ReceiverMethodProofKind::ClassMethod,
                ReceiverMethodSlotGuard::new(143, ReceiverMethodSlotGuardKind::ClassMethodSlot),
            ),
        ])
        .expect("direct eval should lower ambient class member fast paths");
    assert!(lowered.hir.blocks[0].operations.iter().any(|operation| {
        matches!(
            operation.kind,
            HirOperationKind::LoadLocation {
                location: MemoryLocation::Field(field_id),
                ..
            } if field_id == FieldId::new(141)
        )
    }));
    assert!(lowered.hir.blocks[0].operations.iter().any(|operation| {
        matches!(
            operation.kind,
            HirOperationKind::LoadLocation {
                location: MemoryLocation::Field(field_id),
                ..
            } if field_id == FieldId::new(143)
        )
    }));
    assert_eq!(lowered.call_sites.len(), 1);
    assert_eq!(
        lowered.call_sites[0].slot_guard(),
        Some(ReceiverMethodSlotGuard::new(
            143,
            ReceiverMethodSlotGuardKind::ClassMethodSlot,
        ))
    );
}

#[test]
fn dynamic_frontend_function_constructor_parameters_use_prepared_ambient_class_metadata_for_fast_member_lowering(
) {
    let ambient = prepare_ambient_declarations(&[AmbientDeclarationSource::script(
        FileId::new(942),
        "declare class Service {\n  value: number;\n  ping(value: number): number;\n}"
            .to_string(),
    )])
    .expect("ambient class metadata should prepare");
    let request =
        DynamicCodeRequest::function_constructor(38, 707, Some(9), 0xCC06, 0xBEEF, 5);
    let parameters = vec![
        DynamicFunctionConstructorParameter::new(
            "service",
            CheckedType::Known(TrackedTypeSet::OBJECT),
        )
        .with_declared_type_text("Service"),
        DynamicFunctionConstructorParameter::new("next", CheckedType::Known(TrackedTypeSet::NUMBER)),
    ];
    let program =
        prepare_dynamic_code_frontend_with_prepared_ambient_and_constructor_parameters(
            FileId::new(943),
            "service.value = next;\nreturn service.ping(next);\n",
            &request,
            None,
            parameters,
            &ambient,
        );

    assert!(program.bound.diagnostics.is_empty(), "{:#?}", program.bound.diagnostics);
    assert!(
        program.checked.diagnostics.is_empty(),
        "{:#?}",
        program.checked.diagnostics
    );

    let service_symbol = program
        .bound
        .resolve_symbol(program.bound.root_scope, "Service")
        .expect("ambient class symbol should bind");
    let method_start = program
        .source
        .text()
        .find("service.ping")
        .expect("function constructor member call should exist");
    let method_span = program
        .source
        .span(method_start, method_start + "service.ping".len())
        .expect("function constructor member call span should resolve");
    let receiver_span = program
        .source
        .span(method_start, method_start + "service".len())
        .expect("function constructor receiver span should resolve");
    assert_eq!(
        program.checked.exact_receiver_type_for_span(receiver_span),
        Some(service_symbol)
    );
    assert!(program.checked.member_slot_evidence_for_span(method_span).any(|fact| {
        matches!(
            &fact.kind,
            CheckedMemberSlotEvidenceKind::ReceiverMethod {
                receiver_type,
                member_name,
                ..
            } if *receiver_type == service_symbol && member_name == "ping"
        )
    }));

    let lowered = program
        .lower_to_hir(&[
            FrontendMemberSlotBinding::property(
                service_symbol,
                "value",
                ReceiverPropertyProofKind::ClassDataProperty,
                ReceiverMethodSlotGuard::new(
                    151,
                    ReceiverMethodSlotGuardKind::ClassDataPropertySlot,
                ),
            ),
            FrontendMemberSlotBinding::new(
                service_symbol,
                "ping",
                ReceiverMethodProofKind::ClassMethod,
                ReceiverMethodSlotGuard::new(153, ReceiverMethodSlotGuardKind::ClassMethodSlot),
            ),
        ])
        .expect("function constructor parameters should lower ambient class member fast paths");
    assert!(lowered.hir.blocks[0].operations.iter().any(|operation| {
        matches!(
            operation.kind,
            HirOperationKind::StoreLocation {
                location: MemoryLocation::Field(field_id),
                ..
            } if field_id == FieldId::new(151)
        )
    }));
    assert!(lowered.hir.blocks[0].operations.iter().any(|operation| {
        matches!(
            operation.kind,
            HirOperationKind::LoadLocation {
                location: MemoryLocation::Field(field_id),
                ..
            } if field_id == FieldId::new(153)
        )
    }));
    assert_eq!(lowered.call_sites.len(), 1);
    assert_eq!(
        lowered.call_sites[0].slot_guard(),
        Some(ReceiverMethodSlotGuard::new(
            153,
            ReceiverMethodSlotGuardKind::ClassMethodSlot,
        ))
    );
}

#[test]
fn dynamic_frontend_non_direct_kinds_ignore_supplied_lexical_environment() {
    let lexical_environment = DynamicLexicalEnvironment::new(
        46,
        vec![DynamicLexicalBinding::new(
            "counter",
            DeclarationKind::Let,
            CheckedType::Known(TrackedTypeSet::NUMBER),
            EnvironmentSlotId::new(0),
        )],
    );
    let cases = vec![
        (
            DynamicCodeRequest::indirect_eval(35, 704, Some(9), 0xCC03, 1),
            "counter;\n",
            SyntaxNodeKind::Script,
        ),
        (
            DynamicCodeRequest::function_constructor(35, 704, Some(9), 0xCC04, 0xBEEF, 2),
            "return counter;\n",
            SyntaxNodeKind::FunctionConstructorBody,
        ),
        (
            DynamicCodeRequest::generated_module(35, 704, Some(9), 0xCC05, 77, 0xABCD, None),
            "counter;\n",
            SyntaxNodeKind::Module,
        ),
    ];

    for (index, (request, source, expected_root_kind)) in cases.into_iter().enumerate() {
        let program = prepare_dynamic_code_frontend(
            FileId::new(903 + u32::try_from(index).expect("small test index")),
            source,
            &request,
            Some(lexical_environment.clone()),
        );
        assert_eq!(program.parsed.root.kind(), expected_root_kind);
        assert!(
            program
                .bound
                .resolve_symbol(program.bound.root_scope, "counter")
                .is_none()
        );

        let reference = program
            .checked
            .references
            .iter()
            .find(|reference| reference.name == "counter")
            .expect("non-direct dynamic code should still record identifier references");
        assert_eq!(reference.symbol, None);
        assert_eq!(reference.ty, CheckedType::Unknown);
    }
}

#[test]
fn jit_tooling_pins_retain_retired_images_after_cache_and_handle_drop() {
    let cache = JitCodeCache::new(JitCodeCacheConfig::unbounded());
    let key = sample_jit_key(9, 0xAAAA, JitOptimizationTier::Cold);
    let handle = install_cached_fragment(&cache, key, 83, 4305);
    let pin = handle.pin_for_tooling(JitToolingPinKind::CrashReporter);
    let safepoint_pc = handle.entry_address() + 8;

    assert_eq!(handle.tooling_pin_count(), 1);
    assert_eq!(pin.kind(), JitToolingPinKind::CrashReporter);
    assert_eq!(*pin.key(), key);
    assert_eq!(pin.fragment_id(), 4305);
    assert_eq!(pin.function_id(), 8801);
    assert_eq!(pin.debug_record_id(), 15001);
    assert_eq!(pin.unwind_record_id(), 9801);
    assert!(pin.contains_pc(safepoint_pc));
    assert_eq!(pin.published_image().image_id(), 83);

    let lookup = pin
        .lookup_pc(safepoint_pc)
        .expect("tooling pin should resolve the published safepoint");
    assert_eq!(lookup.image_id, 83);
    assert_eq!(lookup.code_range.function_id, 8801);
    assert_eq!(
        lookup
            .safepoint
            .as_ref()
            .map(|safepoint| safepoint.safepoint_id),
        Some(1)
    );
    let frame = lookup
        .symbolized_frame
        .as_ref()
        .expect("tooling pin should preserve debug symbolization");
    assert_eq!(frame.function_name, "jit_fragment");
    assert_eq!(frame.source_name, "eval://fragment-8801");
    assert_eq!(frame.debug_record_id, 15001);
    assert_eq!(frame.line, 41);
    assert_eq!(frame.column, 3);

    assert_eq!(
        cache
            .invalidate(JitCacheInvalidation::Realm(9))
            .expect("realm invalidation should retire the semantic cache entry"),
        1
    );
    assert_eq!(cache.active_entry_count(), 0);
    assert_eq!(cache.active_image_count(), 1);

    drop(handle);
    assert_eq!(cache.active_image_count(), 0);
    assert_eq!(cache.retired_image_count(), 1);
    assert_eq!(cache.sweep_retired_images(), 1);
    assert_eq!(cache.retired_image_count(), 0);
    assert!(!cache.lookup_pc(safepoint_pc).is_hit());

    let retained_lookup = pin
        .lookup_pc(safepoint_pc)
        .expect("tooling pin should retain retired image metadata after registry sweep");
    assert_eq!(retained_lookup.code_range.function_id, 8801);
    assert_eq!(
        retained_lookup
            .safepoint
            .as_ref()
            .map(|safepoint| safepoint.safepoint_id),
        Some(1)
    );
    assert_eq!(
        retained_lookup
            .symbolized_frame
            .as_ref()
            .map(|frame| frame.debug_record_id),
        Some(15001)
    );
}

#[test]
fn dynamic_code_objects_can_issue_tooling_pins_from_owned_code_handles() {
    let cache = JitCodeCache::new(JitCodeCacheConfig::unbounded());
    let function_key = sample_jit_key(10, 0xABCD, JitOptimizationTier::Cold);
    let module_key = sample_generated_module_key(10, 0xBCDE, 22, 77, JitOptimizationTier::Cold);

    let function = DynamicFunctionObject::new(
        install_cached_fragment(&cache, function_key, 84, 4306),
        dynamic_code_origin(DynamicCodeKind::DirectEval, 10, 0xABCD),
        None,
        None,
    );
    let module = GeneratedModuleObject::new(
        install_cached_fragment(&cache, module_key, 85, 4307),
        dynamic_code_origin(DynamicCodeKind::GeneratedModule, 10, 0xBCDE),
        Some(22),
        Vec::new(),
        None,
        GeneratedModuleState::Evaluating,
    );

    let function_pin = function.pin_for_tooling(JitToolingPinKind::Debugger);
    let module_pin = module.pin_for_tooling(JitToolingPinKind::Profiler);

    assert_eq!(function_pin.kind(), JitToolingPinKind::Debugger);
    assert_eq!(module_pin.kind(), JitToolingPinKind::Profiler);
    assert_eq!(
        function_pin.fragment_id(),
        function.code_handle().fragment_id()
    );
    assert_eq!(module_pin.fragment_id(), module.code_handle().fragment_id());
    assert_eq!(function.code_handle().tooling_pin_count(), 1);
    assert_eq!(module.code_handle().tooling_pin_count(), 1);
    assert_eq!(
        function_pin
            .lookup_pc(function.code_handle().entry_address() + 8)
            .unwrap()
            .code_range
            .function_id,
        8801
    );
    assert_eq!(
        module_pin
            .lookup_pc(module.code_handle().entry_address() + 8)
            .unwrap()
            .code_range
            .function_id,
        8801
    );
}

#[test]
fn jit_code_cache_rejects_duplicate_semantic_keys() {
    let cache = JitCodeCache::new(JitCodeCacheConfig::unbounded());
    let key = sample_jit_key(5, 0x5555, JitOptimizationTier::Cold);

    install_cached_fragment(&cache, key, 74, 4207);
    let lowered = lower_mir_to_lir(&managed_direct_function()).expect("lowering should succeed");
    let layout = sample_jit_fragment_layout();
    let error = cache
        .install_fragment(
            key,
            75,
            4208,
            MachineCodeSection::with_alignment(vec![0xCC; 96], 32)
                .expect("section alignment should validate"),
            AotImageFunction {
                function: &lowered,
                layout: &layout,
            },
        )
        .expect_err("duplicate semantic keys must be rejected");
    assert!(
        error
            .to_string()
            .contains("JIT cache already contains semantic key")
    );
}

#[test]
fn compiler_can_derive_aot_layouts_from_lir_live_roots() {
    let lowered =
        lower_mir_to_lir(&stack_map_derivation_function()).expect("lowering should succeed");
    let layout =
        derive_aot_function_layout(&lowered, &stack_map_derivation_seed()).expect("layout derives");

    assert_eq!(layout.function_id, 7201);
    assert_eq!(layout.safepoints.len(), 2);
    assert_eq!(
        layout.safepoints[0].roots,
        vec![
            StackMapRootBinding {
                value: ValueId::new(1),
                location_kind: StackMapLocationKind::Register,
                root_kind: StackMapRootKind::TaggedValue,
                register_id: 5,
                offset_or_index: 0,
                flags: 0,
            },
            StackMapRootBinding {
                value: ValueId::new(2),
                location_kind: StackMapLocationKind::FrameBaseOffset,
                root_kind: StackMapRootKind::EnvironmentObject,
                register_id: 0,
                offset_or_index: -24,
                flags: 0,
            },
        ]
    );
    assert_eq!(
        layout.safepoints[1].roots,
        vec![StackMapRootBinding {
            value: ValueId::new(1),
            location_kind: StackMapLocationKind::CfaOffset,
            root_kind: StackMapRootKind::FrameHandleValue,
            register_id: 0,
            offset_or_index: -8,
            flags: 0,
        }]
    );
}

#[test]
fn derived_aot_layout_rejects_missing_live_root_locations() {
    let lowered =
        lower_mir_to_lir(&stack_map_derivation_function()).expect("lowering should succeed");
    let mut seed = stack_map_derivation_seed();
    seed.safepoints[0].values.pop();

    let error = derive_aot_function_layout(&lowered, &seed)
        .expect_err("layout derivation should require every live root");
    assert!(
        error
            .to_string()
            .contains("seed is missing a location for live root value 2")
    );
}

#[test]
fn derived_aot_layout_rejects_dead_root_bindings() {
    let lowered =
        lower_mir_to_lir(&stack_map_derivation_function()).expect("lowering should succeed");
    let mut seed = stack_map_derivation_seed();
    seed.safepoints[1].values.push(StackMapValueLocation {
        value: ValueId::new(2),
        location_kind: StackMapLocationKind::Register,
        root_kind_override: None,
        register_id: 6,
        offset_or_index: 0,
        flags: 0,
    });

    let error = derive_aot_function_layout(&lowered, &seed)
        .expect_err("layout derivation should reject dead roots");
    assert!(
        error
            .to_string()
            .contains("seed binds non-live root value 2")
    );
}

#[test]
fn stack_map_builder_rejects_missing_lir_safepoint_layouts() {
    let lowered = lower_mir_to_lir(&sample_function()).expect("lowering should succeed");
    let layout = AotFunctionLayout {
        function_id: 7002,
        begin_offset: 0,
        end_offset: 64,
        unwind_record_id: 9002,
        unwind: unwind_record(9002),
        debug_record: debug_record(
            7002,
            12002,
            0,
            "tests/stack_map_builder.ts",
            "stack_map_builder",
            80,
        ),
        safepoints: vec![AotSafepointLayout {
            id: SafepointId::new(1),
            code_offset: 12,
            frame_size: 32,
            roots: vec![StackMapRootBinding {
                value: ValueId::new(2),
                location_kind: StackMapLocationKind::CfaOffset,
                root_kind: StackMapRootKind::TaggedValue,
                register_id: 0,
                offset_or_index: -8,
                flags: 0,
            }],
        }],
    };

    let error = build_aot_image_spec(
        56,
        0x2000,
        &[AotImageFunction {
            function: &lowered,
            layout: &layout,
        }],
    )
    .expect_err("layout should cover every lowered safepoint");
    assert!(
        error
            .to_string()
            .contains("layout is missing safepoints for ids 2, 3")
    );
}

#[test]
fn optimizer_folds_constants_canonicalizes_control_flow_and_prunes_unreachable_blocks() {
    let argument = ValueId::new(1);
    let folded_rhs = ValueId::new(2);
    let commuted = ValueId::new(3);
    let predicate = ValueId::new(4);
    let payload = ValueId::new(5);

    let function = MirFunction {
        name: "fold_and_thread".to_string(),
        entry: BlockId::new(0),
        environment: EnvironmentContract::default(),
        blocks: vec![
            MirBlock::new(
                BlockId::new(0),
                vec![
                    MirInstruction::new(
                        Some(argument),
                        MirInstructionKind::LoadArgument { index: 0 },
                        EffectBundle::default(),
                    ),
                    MirInstruction::new(
                        Some(folded_rhs),
                        MirInstructionKind::ConstantI32(7),
                        EffectBundle::default(),
                    ),
                    MirInstruction::new(
                        Some(commuted),
                        MirInstructionKind::BinaryI32 {
                            op: I32BinaryOp::Add,
                            lhs: folded_rhs,
                            rhs: argument,
                        },
                        EffectBundle::default(),
                    ),
                    MirInstruction::new(
                        Some(payload),
                        MirInstructionKind::BinaryI32 {
                            op: I32BinaryOp::Mul,
                            lhs: folded_rhs,
                            rhs: folded_rhs,
                        },
                        EffectBundle::default(),
                    ),
                    MirInstruction::new(
                        Some(predicate),
                        MirInstructionKind::BinaryI32 {
                            op: I32BinaryOp::Eq,
                            lhs: payload,
                            rhs: payload,
                        },
                        EffectBundle::default(),
                    ),
                ],
                MirTerminator::new(
                    MirTerminatorKind::Branch {
                        condition: predicate,
                        then_target: BlockId::new(2),
                        else_target: BlockId::new(1),
                    },
                    EffectBundle::default(),
                ),
            ),
            MirBlock::new(
                BlockId::new(1),
                Vec::new(),
                MirTerminator::new(
                    MirTerminatorKind::Return { value: None },
                    EffectBundle::default(),
                ),
            ),
            MirBlock::new(
                BlockId::new(2),
                Vec::new(),
                MirTerminator::new(
                    MirTerminatorKind::Jump {
                        target: BlockId::new(3),
                        is_loop_backedge: false,
                    },
                    EffectBundle::default(),
                ),
            ),
            MirBlock::new(
                BlockId::new(3),
                Vec::new(),
                MirTerminator::new(
                    MirTerminatorKind::Jump {
                        target: BlockId::new(4),
                        is_loop_backedge: false,
                    },
                    EffectBundle::default(),
                ),
            ),
            MirBlock::new(
                BlockId::new(4),
                Vec::new(),
                MirTerminator::new(
                    MirTerminatorKind::Return {
                        value: Some(payload),
                    },
                    EffectBundle::default(),
                ),
            ),
        ],
    };

    let optimized = optimize_mir(&function).expect("optimization should succeed");
    assert_eq!(optimized.summary.canonicalized_binary_operands, 1);
    assert_eq!(optimized.summary.folded_binary_i32, 2);
    assert_eq!(optimized.summary.folded_constant_branches, 1);
    assert_eq!(optimized.summary.threaded_jumps, 3);
    assert_eq!(optimized.summary.removed_unreachable_blocks, 3);
    assert_eq!(optimized.function.blocks.len(), 2);

    let entry = &optimized.function.blocks[0];
    assert!(matches!(
        entry.instructions[2].kind,
        MirInstructionKind::BinaryI32 {
            op: I32BinaryOp::Add,
            lhs,
            rhs,
        } if lhs == argument && rhs == folded_rhs
    ));
    assert!(matches!(
        entry.instructions[3].kind,
        MirInstructionKind::ConstantI32(49)
    ));
    assert!(matches!(
        entry.instructions[4].kind,
        MirInstructionKind::ConstantI32(1)
    ));
    assert!(matches!(
        entry.terminator.kind,
        MirTerminatorKind::Jump {
            target,
            is_loop_backedge: false,
        } if target == BlockId::new(4)
    ));

    let lowered = lower_mir_to_lir(&optimized.function).expect("optimized MIR should still lower");
    assert!(matches!(
        lowered.blocks[0].instructions[2],
        LirInstruction::BinaryI32 {
            op: I32BinaryOp::Add,
            lhs,
            rhs,
            ..
        } if lhs == argument && rhs == folded_rhs
    ));
    assert!(matches!(
        lowered.blocks[0].instructions[3],
        LirInstruction::ConstantI32 { value: 49, .. }
    ));
}

#[test]
fn optimizer_preserves_loop_backedge_safepoints_when_threading_jumps() {
    let function = MirFunction {
        name: "thread_backedge".to_string(),
        entry: BlockId::new(0),
        environment: EnvironmentContract::default(),
        blocks: vec![
            MirBlock::new(
                BlockId::new(0),
                Vec::new(),
                MirTerminator::new(
                    MirTerminatorKind::Jump {
                        target: BlockId::new(1),
                        is_loop_backedge: false,
                    },
                    EffectBundle::default(),
                ),
            ),
            MirBlock::new(
                BlockId::new(1),
                Vec::new(),
                MirTerminator::new(
                    MirTerminatorKind::Jump {
                        target: BlockId::new(2),
                        is_loop_backedge: true,
                    },
                    EffectBundle::default().with_safepoint(SafepointBehavior::LoopBackedge),
                ),
            ),
            MirBlock::new(
                BlockId::new(2),
                Vec::new(),
                MirTerminator::new(
                    MirTerminatorKind::Return { value: None },
                    EffectBundle::default(),
                ),
            ),
        ],
    };

    let optimized = optimize_mir(&function).expect("optimization should succeed");
    let entry = &optimized.function.blocks[0];
    assert!(matches!(
        entry.terminator.kind,
        MirTerminatorKind::Jump {
            target,
            is_loop_backedge: true,
        } if target == BlockId::new(2)
    ));
    assert_eq!(
        entry.terminator.effects.safepoint,
        SafepointBehavior::LoopBackedge
    );

    let lowered = lower_mir_to_lir(&optimized.function).expect("threaded jump should still lower");
    assert!(matches!(
        lowered.blocks[0].instructions.as_slice(),
        [LirInstruction::Safepoint(safepoint)]
            if safepoint.kind == SafepointBehavior::LoopBackedge
    ));
}

#[test]
fn optimizer_canonicalizes_same_target_branches_into_jumps() {
    let condition = ValueId::new(1);
    let function = MirFunction {
        name: "same_target_branch".to_string(),
        entry: BlockId::new(0),
        environment: EnvironmentContract::default(),
        blocks: vec![
            MirBlock::new(
                BlockId::new(0),
                vec![MirInstruction::new(
                    Some(condition),
                    MirInstructionKind::LoadArgument { index: 0 },
                    EffectBundle::default(),
                )],
                MirTerminator::new(
                    MirTerminatorKind::Branch {
                        condition,
                        then_target: BlockId::new(1),
                        else_target: BlockId::new(1),
                    },
                    EffectBundle::default(),
                ),
            ),
            MirBlock::new(
                BlockId::new(1),
                Vec::new(),
                MirTerminator::new(
                    MirTerminatorKind::Return { value: None },
                    EffectBundle::default(),
                ),
            ),
        ],
    };

    let optimized = optimize_mir(&function).expect("optimization should succeed");
    assert_eq!(optimized.summary.canonicalized_same_target_branches, 1);
    assert!(matches!(
        optimized.function.blocks[0].terminator.kind,
        MirTerminatorKind::Jump {
            target,
            is_loop_backedge: false,
        } if target == BlockId::new(1)
    ));
}

#[test]
fn optimizer_elides_allocation_proven_refinements_and_optimized_lir_strips_aliases() {
    let array = ValueId::new(1);
    let non_null = ValueId::new(2);
    let heap = ValueId::new(3);
    let typed = ValueId::new(4);
    let function = MirFunction {
        name: "allocation_refinements".to_string(),
        entry: BlockId::new(0),
        environment: EnvironmentContract::default(),
        blocks: vec![MirBlock::new(
            BlockId::new(0),
            vec![
                MirInstruction::new(
                    Some(array),
                    MirInstructionKind::Allocate {
                        site: AllocationSiteId::new(81),
                        family: AllocationFamily::Array,
                    },
                    EffectBundle::default()
                        .with_allocation(AllocationBehavior::Nursery)
                        .with_safepoint(SafepointBehavior::AllocationSlowPath),
                ),
                MirInstruction::new(
                    Some(non_null),
                    MirInstructionKind::RefineValue {
                        value: array,
                        refinement: ValueRefinement::NonNull,
                    },
                    EffectBundle::default(),
                ),
                MirInstruction::new(
                    Some(heap),
                    MirInstructionKind::RefineValue {
                        value: non_null,
                        refinement: ValueRefinement::HeapObject,
                    },
                    EffectBundle::default(),
                ),
                MirInstruction::new(
                    Some(typed),
                    MirInstructionKind::RefineValue {
                        value: heap,
                        refinement: ValueRefinement::ObjectFamily(AllocationFamily::Array),
                    },
                    EffectBundle::default(),
                ),
            ],
            MirTerminator::new(
                MirTerminatorKind::Return { value: Some(typed) },
                EffectBundle::default(),
            ),
        )],
    };

    let optimized = optimize_mir(&function).expect("optimization should succeed");
    assert_eq!(optimized.summary.elided_non_null_guards, 1);
    assert_eq!(optimized.summary.elided_type_guards, 2);
    assert_eq!(optimized.function.blocks[0].instructions.len(), 1);
    assert!(matches!(
        optimized.function.blocks[0].instructions[0].kind,
        MirInstructionKind::Allocate {
            family: AllocationFamily::Array,
            ..
        }
    ));
    assert!(matches!(
        optimized.function.blocks[0].terminator.kind,
        MirTerminatorKind::Return { value: Some(value) } if value == array
    ));

    let lowered = lower_mir_to_lir(&optimized.function)
        .expect("optimized refinements should disappear before LIR lowering");
    assert_eq!(lowered.blocks[0].instructions.len(), 2);
    assert!(matches!(
        lowered.blocks[0].instructions[0],
        LirInstruction::Allocate {
            family: AllocationFamily::Array,
            ..
        }
    ));
    assert!(matches!(
        lowered.blocks[0].instructions[1],
        LirInstruction::Safepoint(_)
    ));
    assert!(matches!(
        lowered.blocks[0].terminator.kind,
        ts4::compiler::LirTerminatorKind::Return { value: Some(value) } if value == array
    ));
}

#[test]
fn optimizer_devirtualizes_indirect_managed_calls_from_exact_target_refinements() {
    let callee = ValueId::new(1);
    let refined_callee = ValueId::new(2);
    let payload = ValueId::new(3);
    let result = ValueId::new(4);
    let function = MirFunction {
        name: "managed_devirt".to_string(),
        entry: BlockId::new(0),
        environment: EnvironmentContract::default(),
        blocks: vec![MirBlock::new(
            BlockId::new(0),
            vec![
                MirInstruction::new(
                    Some(callee),
                    MirInstructionKind::LoadArgument { index: 0 },
                    EffectBundle::default(),
                ),
                MirInstruction::new(
                    Some(refined_callee),
                    MirInstructionKind::RefineCallTarget {
                        value: callee,
                        target: KnownCallTarget::ManagedFunction(77),
                    },
                    EffectBundle::default(),
                ),
                MirInstruction::new(
                    Some(payload),
                    MirInstructionKind::LoadArgument { index: 1 },
                    EffectBundle::default(),
                ),
                MirInstruction::new(
                    Some(result),
                    MirInstructionKind::Call {
                        target: CallTarget::Indirect(refined_callee),
                        abi: CallAbi::Managed,
                        args: vec![payload],
                        host_wait: None,
                    },
                    EffectBundle::default().with_safepoint(SafepointBehavior::Call),
                ),
            ],
            MirTerminator::new(
                MirTerminatorKind::Return {
                    value: Some(result),
                },
                EffectBundle::default(),
            ),
        )],
    };

    let optimized = optimize_mir(&function).expect("optimization should succeed");
    assert_eq!(optimized.summary.devirtualized_managed_calls, 1);
    assert_eq!(optimized.summary.devirtualized_jit_entry_calls, 0);
    assert_eq!(optimized.summary.devirtualized_jit_callback_calls, 0);
    assert_eq!(optimized.function.blocks[0].instructions.len(), 3);
    assert!(matches!(
        optimized.function.blocks[0].instructions[2].kind,
        MirInstructionKind::Call {
            target: CallTarget::ManagedFunction(77),
            abi: CallAbi::Managed,
            ..
        }
    ));

    let lowered = lower_mir_to_lir(&optimized.function).expect("optimized MIR should lower");
    let planned = plan_js_calls(&lowered).expect("managed direct call should plan");
    assert_eq!(planned[0].entrypoint, JsCallEntrypoint::ManagedDirect);
    assert_eq!(planned[0].target, JsCallTarget::ManagedFunction(77));
}

#[test]
fn optimizer_devirtualizes_indirect_managed_calls_from_frontend_exact_call_target_evidence() {
    let (source, checked) = checked_typescript_script("function callee() {}\ncallee!;\n");
    let callee_span = call_target_span(&source, &checked, "callee!");

    let callee = ValueId::new(1);
    let payload = ValueId::new(2);
    let result = ValueId::new(3);
    let external = lower_checked_call_target_evidence(
        &checked,
        &[CheckedCallTargetLowering::exact_local(
            callee_span,
            callee,
            KnownCallTarget::ManagedFunction(77),
        )],
    );
    let function =
        single_indirect_managed_call_function("managed_devirt_frontend", callee, payload, result);

    let optimized = optimize_mir_with_call_target_evidence(&function, &external)
        .expect("optimization with frontend call-target evidence should succeed");
    assert_eq!(optimized.summary.devirtualized_managed_calls, 1);
    assert!(matches!(
        optimized.function.blocks[0].instructions[2].kind,
        MirInstructionKind::Call {
            target: CallTarget::ManagedFunction(77),
            abi: CallAbi::Managed,
            ..
        }
    ));
}

#[test]
fn optimizer_devirtualizes_indirect_managed_calls_from_frontend_const_alias_evidence() {
    let (source, checked) =
        checked_typescript_script("function callee() {}\nconst alias = callee;\nalias;\n");
    let callee_span = call_target_span(&source, &checked, "alias");

    let callee = ValueId::new(1);
    let payload = ValueId::new(2);
    let result = ValueId::new(3);
    let external = lower_checked_call_target_evidence(
        &checked,
        &[CheckedCallTargetLowering::exact_local(
            callee_span,
            callee,
            KnownCallTarget::ManagedFunction(78),
        )],
    );
    let function = single_indirect_managed_call_function(
        "managed_devirt_frontend_alias",
        callee,
        payload,
        result,
    );

    let optimized = optimize_mir_with_call_target_evidence(&function, &external)
        .expect("optimization with frontend alias call-target evidence should succeed");
    assert_eq!(optimized.summary.devirtualized_managed_calls, 1);
    assert!(matches!(
        optimized.function.blocks[0].instructions[2].kind,
        MirInstructionKind::Call {
            target: CallTarget::ManagedFunction(78),
            abi: CallAbi::Managed,
            ..
        }
    ));
}

#[test]
fn optimizer_stays_conservative_when_any_erases_frontend_const_alias_evidence() {
    let (source, checked) =
        checked_typescript_script("function callee() {}\nconst alias: any = callee;\nalias;\n");
    let alias_start = source
        .text()
        .rfind("alias")
        .expect("alias use should exist");
    let alias_span = source
        .span(alias_start, alias_start + "alias".len())
        .expect("alias span should resolve");

    let callee = ValueId::new(1);
    let payload = ValueId::new(2);
    let result = ValueId::new(3);
    let external = lower_checked_call_target_evidence(
        &checked,
        &[CheckedCallTargetLowering::exact_local(
            alias_span,
            callee,
            KnownCallTarget::ManagedFunction(79),
        )],
    );
    let function = single_indirect_managed_call_function(
        "managed_devirt_frontend_any_alias",
        callee,
        payload,
        result,
    );

    let optimized = optimize_mir_with_call_target_evidence(&function, &external)
        .expect("optimization with any-erased alias should stay conservative");
    assert_eq!(optimized.summary.devirtualized_managed_calls, 0);
    assert!(matches!(
        optimized.function.blocks[0].instructions[2].kind,
        MirInstructionKind::Call {
            target: CallTarget::Indirect(_),
            abi: CallAbi::Managed,
            ..
        }
    ));
}

#[test]
fn frontend_receiver_method_proofs_lower_with_explicit_class_slot_guards() {
    let (source, checked) = checked_typescript_script(
        "class Service {\n\
           ping() {}\n\
          }\n\
          const service = new Service();\n\
          service.ping;\n",
    );
    let callee_span = call_target_span(&source, &checked, "service.ping");

    let callee = ValueId::new(1);
    let payload = ValueId::new(2);
    let result = ValueId::new(3);
    let external = lower_checked_call_target_evidence(
        &checked,
        &[CheckedCallTargetLowering::guarded_receiver_method(
            callee_span,
            callee,
            KnownCallTarget::ManagedFunction(88),
            ReceiverMethodSlotGuard::new(17, ReceiverMethodSlotGuardKind::ClassMethodSlot),
        )],
    );
    let function = single_indirect_managed_call_function(
        "managed_devirt_receiver_class_guarded",
        callee,
        payload,
        result,
    );

    let optimized = optimize_mir_with_call_target_evidence(&function, &external)
        .expect("optimization with guarded receiver-method metadata should succeed");
    assert_eq!(optimized.summary.devirtualized_managed_calls, 1);
    assert!(matches!(
        optimized.function.blocks[0].instructions[2].kind,
        MirInstructionKind::Call {
            target: CallTarget::ManagedFunction(88),
            abi: CallAbi::Managed,
            ..
        }
    ));
}

#[test]
fn optimizer_stays_conservative_when_any_erases_frontend_receiver_method_evidence() {
    let (source, checked) = checked_typescript_script(
        "class Service {\n\
           ping() {}\n\
         }\n\
         const service: any = new Service();\n\
         service.ping;\n",
    );
    let callee_start = source
        .text()
        .find("service.ping")
        .expect("receiver member use should exist");
    let callee_span = source
        .span(callee_start, callee_start + "service.ping".len())
        .expect("receiver member span should resolve");

    let callee = ValueId::new(1);
    let payload = ValueId::new(2);
    let result = ValueId::new(3);
    let external = lower_checked_call_target_evidence(
        &checked,
        &[CheckedCallTargetLowering::guarded_receiver_method(
            callee_span,
            callee,
            KnownCallTarget::ManagedFunction(93),
            ReceiverMethodSlotGuard::new(47, ReceiverMethodSlotGuardKind::ClassMethodSlot),
        )],
    );
    let function = single_indirect_managed_call_function(
        "managed_devirt_receiver_any_erased",
        callee,
        payload,
        result,
    );

    let optimized = optimize_mir_with_call_target_evidence(&function, &external)
        .expect("optimization with any-erased receiver should stay conservative");
    assert_eq!(optimized.summary.devirtualized_managed_calls, 0);
    assert!(matches!(
        optimized.function.blocks[0].instructions[2].kind,
        MirInstructionKind::Call {
            target: CallTarget::Indirect(_),
            abi: CallAbi::Managed,
            ..
        }
    ));
}

#[test]
fn optimizer_stays_conservative_when_direct_eval_blocks_frontend_exact_call_target_evidence() {
    let (source, checked) = checked_typescript_script(
        "function callee() {}\n\
         function demo() {\n\
           eval(\"callee = undefined\");\n\
           callee;\n\
         }\n",
    );
    let callee_start = source
        .text()
        .rfind("callee;")
        .expect("direct-eval-visible callee use should exist");
    let callee_span = source
        .span(callee_start, callee_start + "callee".len())
        .expect("callee span should resolve");

    let callee = ValueId::new(1);
    let payload = ValueId::new(2);
    let result = ValueId::new(3);
    let external = lower_checked_call_target_evidence(
        &checked,
        &[CheckedCallTargetLowering::exact_local(
            callee_span,
            callee,
            KnownCallTarget::ManagedFunction(94),
        )],
    );
    let function = single_indirect_managed_call_function(
        "managed_devirt_direct_eval_exact_local",
        callee,
        payload,
        result,
    );

    let optimized = optimize_mir_with_call_target_evidence(&function, &external)
        .expect("optimization with direct-eval-visible callee should stay conservative");
    assert_eq!(optimized.summary.devirtualized_managed_calls, 0);
    assert!(matches!(
        optimized.function.blocks[0].instructions[2].kind,
        MirInstructionKind::Call {
            target: CallTarget::Indirect(_),
            abi: CallAbi::Managed,
            ..
        }
    ));
}

#[test]
fn optimizer_stays_conservative_when_direct_eval_blocks_frontend_receiver_method_evidence() {
    let (source, checked) = checked_typescript_script(
        "class Service {\n\
            ping() {}\n\
          }\n\
          function demo(service: Service) {\n\
            eval(\"service = undefined\");\n\
            service.ping;\n\
          }\n",
    );
    let callee_start = source
        .text()
        .find("service.ping")
        .expect("direct-eval-visible receiver member use should exist");
    let callee_span = source
        .span(callee_start, callee_start + "service.ping".len())
        .expect("receiver member span should resolve");

    let callee = ValueId::new(1);
    let payload = ValueId::new(2);
    let result = ValueId::new(3);
    let external = lower_checked_call_target_evidence(
        &checked,
        &[CheckedCallTargetLowering::guarded_receiver_method(
            callee_span,
            callee,
            KnownCallTarget::ManagedFunction(95),
            ReceiverMethodSlotGuard::new(49, ReceiverMethodSlotGuardKind::ClassMethodSlot),
        )],
    );
    let function = single_indirect_managed_call_function(
        "managed_devirt_direct_eval_receiver",
        callee,
        payload,
        result,
    );

    let optimized = optimize_mir_with_call_target_evidence(&function, &external)
        .expect("optimization with direct-eval-visible receiver should stay conservative");
    assert_eq!(optimized.summary.devirtualized_managed_calls, 0);
    assert!(matches!(
        optimized.function.blocks[0].instructions[2].kind,
        MirInstructionKind::Call {
            target: CallTarget::Indirect(_),
            abi: CallAbi::Managed,
            ..
        }
    ));
}

#[test]
fn frontend_receiver_method_proofs_lower_through_constructor_and_receiver_aliases() {
    let (source, checked) = checked_typescript_script(
        "class Service {\n\
           ping() {}\n\
          }\n\
          const ServiceAlias = Service;\n\
          const service = new ServiceAlias();\n\
          const serviceAlias = service;\n\
          serviceAlias.ping;\n",
    );
    let callee_span = call_target_span(&source, &checked, "serviceAlias.ping");

    let callee = ValueId::new(1);
    let payload = ValueId::new(2);
    let result = ValueId::new(3);
    let external = lower_checked_call_target_evidence(
        &checked,
        &[CheckedCallTargetLowering::guarded_receiver_method(
            callee_span,
            callee,
            KnownCallTarget::ManagedFunction(92),
            ReceiverMethodSlotGuard::new(37, ReceiverMethodSlotGuardKind::ClassMethodSlot),
        )],
    );
    let function = single_indirect_managed_call_function(
        "managed_devirt_receiver_alias_guarded",
        callee,
        payload,
        result,
    );

    let optimized = optimize_mir_with_call_target_evidence(&function, &external)
        .expect("optimization with aliased receiver-method metadata should succeed");
    assert_eq!(optimized.summary.devirtualized_managed_calls, 1);
    assert!(matches!(
        optimized.function.blocks[0].instructions[2].kind,
        MirInstructionKind::Call {
            target: CallTarget::ManagedFunction(92),
            abi: CallAbi::Managed,
            ..
        }
    ));
}

#[test]
fn frontend_interface_method_proofs_lower_with_explicit_interface_slot_guards() {
    let (source, checked) = checked_typescript_script(
        "interface Worker {\n\
           ping(): void;\n\
          }\n\
          let worker: Worker;\n\
          worker.ping;\n",
    );
    let callee_span = call_target_span(&source, &checked, "worker.ping");

    let callee = ValueId::new(1);
    let payload = ValueId::new(2);
    let result = ValueId::new(3);
    let external = lower_checked_call_target_evidence(
        &checked,
        &[CheckedCallTargetLowering::guarded_receiver_method(
            callee_span,
            callee,
            KnownCallTarget::ManagedFunction(89),
            ReceiverMethodSlotGuard::new(23, ReceiverMethodSlotGuardKind::InterfaceMethodSlot),
        )],
    );
    let function = single_indirect_managed_call_function(
        "managed_devirt_interface_method_guarded",
        callee,
        payload,
        result,
    );

    let optimized = optimize_mir_with_call_target_evidence(&function, &external)
        .expect("optimization with guarded interface-method metadata should succeed");
    assert_eq!(optimized.summary.devirtualized_managed_calls, 1);
    assert!(matches!(
        optimized.function.blocks[0].instructions[2].kind,
        MirInstructionKind::Call {
            target: CallTarget::ManagedFunction(89),
            abi: CallAbi::Managed,
            ..
        }
    ));
}

#[test]
fn frontend_interface_callable_property_proofs_lower_with_explicit_slot_guards() {
    let (source, checked) = checked_typescript_script(
        "interface Worker {\n\
           callable?: (value: number) => string;\n\
          }\n\
          let worker: Worker;\n\
          worker.callable;\n",
    );
    let callee_span = call_target_span(&source, &checked, "worker.callable");

    let callee = ValueId::new(1);
    let payload = ValueId::new(2);
    let result = ValueId::new(3);
    let external = lower_checked_call_target_evidence(
        &checked,
        &[CheckedCallTargetLowering::guarded_receiver_method(
            callee_span,
            callee,
            KnownCallTarget::ManagedFunction(90),
            ReceiverMethodSlotGuard::new(
                29,
                ReceiverMethodSlotGuardKind::InterfaceCallablePropertySlot,
            ),
        )],
    );
    let function = single_indirect_managed_call_function(
        "managed_devirt_interface_callable_guarded",
        callee,
        payload,
        result,
    );

    let optimized = optimize_mir_with_call_target_evidence(&function, &external)
        .expect("optimization with guarded interface callable metadata should succeed");
    assert_eq!(optimized.summary.devirtualized_managed_calls, 1);
    assert!(matches!(
        optimized.function.blocks[0].instructions[2].kind,
        MirInstructionKind::Call {
            target: CallTarget::ManagedFunction(90),
            abi: CallAbi::Managed,
            ..
        }
    ));
}

#[test]
fn frontend_receiver_method_proofs_require_matching_slot_guard_kinds() {
    let (source, checked) = checked_typescript_script(
        "interface Worker {\n\
           ping(): void;\n\
          }\n\
          let worker: Worker;\n\
          worker.ping;\n",
    );
    let callee_span = call_target_span(&source, &checked, "worker.ping");

    let callee = ValueId::new(1);
    let payload = ValueId::new(2);
    let result = ValueId::new(3);
    let external = lower_checked_call_target_evidence(
        &checked,
        &[CheckedCallTargetLowering::guarded_receiver_method(
            callee_span,
            callee,
            KnownCallTarget::ManagedFunction(91),
            ReceiverMethodSlotGuard::new(31, ReceiverMethodSlotGuardKind::ClassMethodSlot),
        )],
    );
    let function = single_indirect_managed_call_function(
        "managed_devirt_receiver_guard_mismatch",
        callee,
        payload,
        result,
    );

    let optimized = optimize_mir_with_call_target_evidence(&function, &external)
        .expect("optimization with mismatched receiver guard should stay conservative");
    assert_eq!(optimized.summary.devirtualized_managed_calls, 0);
    assert!(matches!(
        optimized.function.blocks[0].instructions[2].kind,
        MirInstructionKind::Call {
            target: CallTarget::Indirect(_),
            abi: CallAbi::Managed,
            ..
        }
    ));
}

#[test]
fn frontend_member_call_lowering_emits_real_guarded_slot_loads_and_callsite_records() {
    let (source, parsed, bound, checked) = parsed_checked_typescript_script(
        "class Service {\n\
           ping(value: number): number { return value; }\n\
         }\n\
         function invoke(service: Service, payload: number) {\n\
           return service.ping(payload);\n\
         }\n",
    );
    let service_symbol = bound
        .resolve_symbol(bound.root_scope, "Service")
        .expect("class symbol should bind");
    let lowered = lower_frontend_function_to_hir(
        &source,
        &parsed,
        &checked,
        "invoke",
        &[FrontendMemberSlotBinding::new(
            service_symbol,
            "ping",
            ts4::frontend::ReceiverMethodProofKind::ClassMethod,
            ReceiverMethodSlotGuard::new(17, ReceiverMethodSlotGuardKind::ClassMethodSlot),
        )],
    )
    .expect("frontend function should lower");

    assert_eq!(lowered.call_sites.len(), 1);
    assert_eq!(
        source
            .text_for_span(lowered.call_sites[0].span())
            .expect("call-site span should resolve")
            .trim(),
        "service.ping"
    );
    assert_eq!(
        lowered.call_sites[0].slot_guard(),
        Some(ReceiverMethodSlotGuard::new(
            17,
            ReceiverMethodSlotGuardKind::ClassMethodSlot
        ))
    );

    assert!(matches!(
        lowered.hir.blocks[0].operations[2].kind,
        HirOperationKind::LoadLocation {
            location: MemoryLocation::Field(field_id),
            ..
        } if field_id == FieldId::new(17)
    ));
    assert!(matches!(
        lowered.hir.blocks[0].operations[3].kind,
        HirOperationKind::Call {
            target: CallTarget::Indirect(_),
            abi: CallAbi::Managed,
            ..
        }
    ));
}

#[test]
fn frontend_member_call_lowering_requires_slot_bindings_for_checked_receiver_proofs() {
    let (source, parsed, bound, checked) = parsed_checked_typescript_script(
        "class Service {\n\
           ping(value: number): number { return value; }\n\
         }\n\
         function invoke(service: Service, payload: number) {\n\
           return service.ping(payload);\n\
         }\n",
    );
    let service_symbol = bound
        .resolve_symbol(bound.root_scope, "Service")
        .expect("class symbol should bind");
    let error = lower_frontend_function_to_hir(&source, &parsed, &checked, "invoke", &[])
        .expect_err("guarded receiver proof without a slot binding should fail closed");

    match error {
        FrontendLoweringError::MissingMemberSlotBinding {
            receiver_type,
            member_name,
            ..
        } => {
            assert_eq!(receiver_type, service_symbol);
            assert_eq!(member_name, "ping");
        }
        other => panic!("unexpected lowering error: {other:?}"),
    }
}

#[test]
fn frontend_member_call_lowering_threads_guarded_receiver_proofs_into_real_mir_calls() {
    let (source, parsed, bound, checked) = parsed_checked_typescript_script(
        "class Service {\n\
           ping(value: number): number { return value; }\n\
         }\n\
         function invoke(service: Service, payload: number) {\n\
           return service.ping(payload);\n\
         }\n",
    );
    let service_symbol = bound
        .resolve_symbol(bound.root_scope, "Service")
        .expect("class symbol should bind");
    let lowered = lower_frontend_function_to_hir(
        &source,
        &parsed,
        &checked,
        "invoke",
        &[FrontendMemberSlotBinding::new(
            service_symbol,
            "ping",
            ts4::frontend::ReceiverMethodProofKind::ClassMethod,
            ReceiverMethodSlotGuard::new(17, ReceiverMethodSlotGuardKind::ClassMethodSlot),
        )],
    )
    .expect("frontend function should lower");
    let mir = lower_hir_to_mir(&lowered.hir).expect("frontend HIR should lower to MIR");
    let lowered_facts = lowered
        .call_sites
        .iter()
        .map(|site| site.with_target(KnownCallTarget::ManagedFunction(188)))
        .collect::<Vec<_>>();
    let external = lower_checked_call_target_evidence(&checked, &lowered_facts);

    let optimized = optimize_mir_with_call_target_evidence(&mir, &external)
        .expect("optimization with frontend-lowered guarded call site should succeed");
    assert_eq!(optimized.summary.devirtualized_managed_calls, 1);
    assert!(matches!(
        optimized.function.blocks[0].instructions[3].kind,
        MirInstructionKind::Call {
            target: CallTarget::ManagedFunction(188),
            abi: CallAbi::Managed,
            ..
        }
    ));
}

#[test]
fn frontend_member_call_lowering_supports_receiver_alias_bindings() {
    let (source, parsed, bound, checked) = parsed_checked_typescript_script(
        "class Service {\n\
           ping(value: number): number { return value; }\n\
         }\n\
         function invoke(service: Service, payload: number) {\n\
           const alias = service;\n\
           return alias.ping(payload);\n\
         }\n",
    );
    let service_symbol = bound
        .resolve_symbol(bound.root_scope, "Service")
        .expect("class symbol should bind");
    let lowered = lower_frontend_function_to_hir(
        &source,
        &parsed,
        &checked,
        "invoke",
        &[FrontendMemberSlotBinding::new(
            service_symbol,
            "ping",
            ts4::frontend::ReceiverMethodProofKind::ClassMethod,
            ReceiverMethodSlotGuard::new(23, ReceiverMethodSlotGuardKind::ClassMethodSlot),
        )],
    )
    .expect("frontend alias-based member call should lower");
    let lowered_facts = lowered
        .call_sites
        .iter()
        .map(|site| site.with_target(KnownCallTarget::ManagedFunction(205)))
        .collect::<Vec<_>>();
    let external = lower_checked_call_target_evidence(&checked, &lowered_facts);
    let optimized = optimize_mir_with_call_target_evidence(
        &lower_hir_to_mir(&lowered.hir).expect("frontend HIR should lower"),
        &external,
    )
    .expect("optimization with alias-based receiver proof should succeed");

    assert_eq!(optimized.summary.devirtualized_managed_calls, 1);
    assert_eq!(
        source
            .text_for_span(lowered.call_sites[0].span())
            .expect("call-site span should resolve")
            .trim(),
        "alias.ping"
    );
}

#[test]
fn frontend_member_call_lowering_supports_destructured_parameter_bindings() {
    let (source, parsed, bound, checked) = parsed_checked_typescript_script(
        "class Service {\n\
           ping(value: number): number { return value; }\n\
         }\n\
         function invoke({ service }: { service: Service }, payload: number) {\n\
           return service.ping(payload);\n\
         }\n",
    );
    let service_symbol = bound
        .resolve_symbol(bound.root_scope, "Service")
        .expect("class symbol should bind");
    let lowered = lower_frontend_function_to_hir(
        &source,
        &parsed,
        &checked,
        "invoke",
        &[FrontendMemberSlotBinding::new(
            service_symbol,
            "ping",
            ts4::frontend::ReceiverMethodProofKind::ClassMethod,
            ReceiverMethodSlotGuard::new(29, ReceiverMethodSlotGuardKind::ClassMethodSlot),
        )],
    )
    .expect("frontend destructured-parameter member call should lower");
    let lowered_facts = lowered
        .call_sites
        .iter()
        .map(|site| site.with_target(KnownCallTarget::ManagedFunction(241)))
        .collect::<Vec<_>>();
    let external = lower_checked_call_target_evidence(&checked, &lowered_facts);
    let optimized = optimize_mir_with_call_target_evidence(
        &lower_hir_to_mir(&lowered.hir).expect("frontend HIR should lower"),
        &external,
    )
    .expect("optimization with destructured-parameter receiver proof should succeed");

    assert_eq!(optimized.summary.devirtualized_managed_calls, 1);
    assert_eq!(
        source
            .text_for_span(lowered.call_sites[0].span())
            .expect("call-site span should resolve")
            .trim(),
        "service.ping"
    );
    assert!(lowered.hir.blocks[0].operations.iter().any(|operation| {
        matches!(
            operation.kind,
            HirOperationKind::Call {
                target: CallTarget::RuntimeHelper(helper),
                abi: CallAbi::RuntimeSafepoint,
                ref args,
                host_wait: None,
            } if helper == FRONTEND_RUNTIME_HELPER_LOAD_NAMED_PROPERTY
                && args.len() == 2
                && args[0] == ValueId::new(1)
        )
    }));
}

#[test]
fn frontend_member_call_lowering_supports_destructured_local_bindings() {
    let (source, parsed, bound, checked) = parsed_checked_typescript_script(
        "class Service {\n\
           ping(value: number): number { return value; }\n\
         }\n\
         function invoke(holder: { service: Service }, list: any, payload: number) {\n\
           const { service: alias } = holder;\n\
           const [first, second] = list;\n\
           return alias.ping(second);\n\
         }\n",
    );
    let service_symbol = bound
        .resolve_symbol(bound.root_scope, "Service")
        .expect("class symbol should bind");
    let lowered = lower_frontend_function_to_hir(
        &source,
        &parsed,
        &checked,
        "invoke",
        &[FrontendMemberSlotBinding::new(
            service_symbol,
            "ping",
            ts4::frontend::ReceiverMethodProofKind::ClassMethod,
            ReceiverMethodSlotGuard::new(31, ReceiverMethodSlotGuardKind::ClassMethodSlot),
        )],
    )
    .expect("frontend destructured-local member call should lower");
    let lowered_facts = lowered
        .call_sites
        .iter()
        .map(|site| site.with_target(KnownCallTarget::ManagedFunction(251)))
        .collect::<Vec<_>>();
    let external = lower_checked_call_target_evidence(&checked, &lowered_facts);
    let optimized = optimize_mir_with_call_target_evidence(
        &lower_hir_to_mir(&lowered.hir).expect("frontend HIR should lower"),
        &external,
    )
    .expect("optimization with destructured-local receiver proof should succeed");

    assert_eq!(optimized.summary.devirtualized_managed_calls, 1);
    assert_eq!(
        source
            .text_for_span(lowered.call_sites[0].span())
            .expect("call-site span should resolve")
            .trim(),
        "alias.ping"
    );
    let property_key_constants = lowered.hir.blocks[0]
        .operations
        .iter()
        .filter_map(|operation| match operation.kind {
            HirOperationKind::ConstantI32(value) => Some(value),
            _ => None,
        })
        .collect::<Vec<_>>();
    assert!(
        property_key_constants.contains(&0) && property_key_constants.contains(&1),
        "array destructuring should synthesize numeric property keys: {property_key_constants:?}"
    );
    let helper_load_bases = lowered.hir.blocks[0]
        .operations
        .iter()
        .filter_map(|operation| match operation.kind {
            HirOperationKind::Call {
                target: CallTarget::RuntimeHelper(helper),
                abi: CallAbi::RuntimeSafepoint,
                ref args,
                host_wait: None,
            } if helper == FRONTEND_RUNTIME_HELPER_LOAD_NAMED_PROPERTY && args.len() == 2 => {
                Some(args[0])
            }
            _ => None,
        })
        .collect::<Vec<_>>();
    assert!(
        helper_load_bases.contains(&ValueId::new(1))
            && helper_load_bases.contains(&ValueId::new(2)),
        "object and array destructuring should both lower through helper-backed property loads: {helper_load_bases:?}"
    );
}

#[test]
fn frontend_lowering_supports_destructuring_defaults_and_rest_bindings() {
    let (source, parsed, _, checked) = parsed_checked_typescript_script(
        "function invoke(holder: any, list: any) {\n\
           const { service = 1, nested: alias, ...restObject } = holder;\n\
           const [, second = 2, ...restList] = list;\n\
           return service;\n\
         }\n",
    );
    let lowered = lower_frontend_function_to_hir(&source, &parsed, &checked, "invoke", &[])
        .expect("destructuring defaults and rest bindings should lower");
    let helper_calls = lowered
        .hir
        .blocks
        .iter()
        .flat_map(|block| block.operations.iter())
        .filter_map(|operation| match operation.kind {
            HirOperationKind::Call {
                target: CallTarget::RuntimeHelper(helper),
                abi,
                ref args,
                host_wait: None,
            } => Some((helper, abi, args.clone())),
            _ => None,
        })
        .collect::<Vec<_>>();
    let constants = lowered
        .hir
        .blocks
        .iter()
        .flat_map(|block| block.operations.iter())
        .filter_map(|operation| match operation.kind {
            HirOperationKind::ConstantI32(value) => operation.result.map(|result| (result, value)),
            _ => None,
        })
        .collect::<BTreeMap<_, _>>();

    assert_eq!(
        helper_calls
            .iter()
            .filter(|(helper, abi, args)| {
                *helper == FRONTEND_RUNTIME_HELPER_IS_UNDEFINED
                    && *abi == CallAbi::RuntimeNoSafepoint
                    && args.len() == 1
            })
            .count(),
        2
    );
    assert!(helper_calls.iter().any(|(helper, abi, args)| {
        *helper == FRONTEND_RUNTIME_HELPER_OBJECT_REST
            && *abi == CallAbi::RuntimeSafepoint
            && args.len() == 3
            && args[0] == ValueId::new(1)
    }));
    let array_rest_call = helper_calls
        .iter()
        .find(|(helper, abi, args)| {
            *helper == FRONTEND_RUNTIME_HELPER_ARRAY_REST
                && *abi == CallAbi::RuntimeSafepoint
                && args.len() == 2
                && args[0] == ValueId::new(2)
        })
        .expect("array rest helper call should be emitted");
    assert_eq!(constants.get(&array_rest_call.2[1]).copied(), Some(2));
}

#[test]
fn frontend_member_property_lowering_emits_real_field_loads() {
    let (source, parsed, bound, checked) = parsed_checked_typescript_script(
        "class Box {\n\
           value: number;\n\
         }\n\
         function read(box: Box) {\n\
           return box.value;\n\
         }\n",
    );
    let box_symbol = bound
        .resolve_symbol(bound.root_scope, "Box")
        .expect("class symbol should bind");
    let lowered = lower_frontend_function_to_hir(
        &source,
        &parsed,
        &checked,
        "read",
        &[FrontendMemberSlotBinding::property(
            box_symbol,
            "value",
            ReceiverPropertyProofKind::ClassDataProperty,
            ReceiverMethodSlotGuard::new(73, ReceiverMethodSlotGuardKind::ClassDataPropertySlot),
        )],
    )
    .expect("frontend property read should lower");

    assert!(lowered.call_sites.is_empty(), "{:#?}", lowered.call_sites);
    assert!(matches!(
        lowered.hir.blocks[0].operations[1].kind,
        HirOperationKind::LoadLocation {
            base,
            location: MemoryLocation::Field(field_id),
        } if base == ValueId::new(1) && field_id == FieldId::new(73)
    ));
}

#[test]
fn frontend_destructured_parameter_property_lowering_emits_real_field_loads() {
    let (source, parsed, bound, checked) = parsed_checked_typescript_script(
        "class Box {\n\
           value: number;\n\
         }\n\
         function read({ value }: Box) {\n\
           return value;\n\
         }\n",
    );
    let box_symbol = bound
        .resolve_symbol(bound.root_scope, "Box")
        .expect("class symbol should bind");
    let lowered = lower_frontend_function_to_hir(
        &source,
        &parsed,
        &checked,
        "read",
        &[FrontendMemberSlotBinding::property(
            box_symbol,
            "value",
            ReceiverPropertyProofKind::ClassDataProperty,
            ReceiverMethodSlotGuard::new(181, ReceiverMethodSlotGuardKind::ClassDataPropertySlot),
        )],
    )
    .expect("destructured parameter property should lower through a direct slot load");

    assert!(lowered.call_sites.is_empty(), "{:#?}", lowered.call_sites);
    assert!(lowered.hir.blocks[0].operations.iter().any(|operation| {
        matches!(
            operation.kind,
            HirOperationKind::LoadLocation {
                base,
                location: MemoryLocation::Field(field_id),
            } if base == ValueId::new(1) && field_id == FieldId::new(181)
        )
    }));
    assert!(!lowered.hir.blocks[0].operations.iter().any(|operation| {
        matches!(
            operation.kind,
            HirOperationKind::Call {
                target: CallTarget::RuntimeHelper(helper),
                abi: CallAbi::RuntimeSafepoint,
                ..
            } if helper == FRONTEND_RUNTIME_HELPER_LOAD_NAMED_PROPERTY
        )
    }));
}

#[test]
fn frontend_destructured_accessor_binding_lowering_stays_on_runtime_helpers() {
    let (source, parsed, _, checked) = parsed_checked_typescript_script(
        "class Box {\n\
           get value(): number { return 1; }\n\
         }\n\
         function read({ value }: Box) {\n\
           return value;\n\
         }\n",
    );
    let lowered = lower_frontend_function_to_hir(&source, &parsed, &checked, "read", &[])
        .expect("destructured accessor binding should remain helper-backed");

    assert!(lowered.hir.blocks[0].operations.iter().any(|operation| {
        matches!(
            operation.kind,
            HirOperationKind::Call {
                target: CallTarget::RuntimeHelper(helper),
                abi: CallAbi::RuntimeSafepoint,
                ref args,
                host_wait: None,
            } if helper == FRONTEND_RUNTIME_HELPER_LOAD_NAMED_PROPERTY
                && args.len() == 2
                && args[0] == ValueId::new(1)
        )
    }));
    assert!(!lowered.hir.blocks[0].operations.iter().any(|operation| {
        matches!(
            operation.kind,
            HirOperationKind::LoadLocation {
                location: MemoryLocation::Field(_),
                ..
            }
        )
    }));
}

#[test]
fn frontend_destructuring_assignment_property_lowering_emits_real_field_loads() {
    let (source, parsed, bound, checked) = parsed_checked_typescript_script(
        "class Box {\n\
           value: number;\n\
         }\n\
         function read(box: Box) {\n\
           let current = 0;\n\
           ({ value: current } = box);\n\
           return current;\n\
         }\n",
    );
    let box_symbol = bound
        .resolve_symbol(bound.root_scope, "Box")
        .expect("class symbol should bind");
    let lowered = lower_frontend_function_to_hir(
        &source,
        &parsed,
        &checked,
        "read",
        &[FrontendMemberSlotBinding::property(
            box_symbol,
            "value",
            ReceiverPropertyProofKind::ClassDataProperty,
            ReceiverMethodSlotGuard::new(311, ReceiverMethodSlotGuardKind::ClassDataPropertySlot),
        )],
    )
    .expect("destructuring assignment property should lower through a direct slot load");

    assert!(lowered.call_sites.is_empty(), "{:#?}", lowered.call_sites);
    assert!(lowered.hir.blocks[0].operations.iter().any(|operation| {
        matches!(
            operation.kind,
            HirOperationKind::LoadLocation {
                base,
                location: MemoryLocation::Field(field_id),
            } if base == ValueId::new(1) && field_id == FieldId::new(311)
        )
    }));
    assert!(!lowered.hir.blocks[0].operations.iter().any(|operation| {
        matches!(
            operation.kind,
            HirOperationKind::Call {
                target: CallTarget::RuntimeHelper(helper),
                abi: CallAbi::RuntimeSafepoint,
                ..
            } if helper == FRONTEND_RUNTIME_HELPER_LOAD_NAMED_PROPERTY
        )
    }));
}

#[test]
fn frontend_destructuring_assignment_lowering_supports_defaults_and_rest_targets() {
    let (source, parsed, bound, checked) = parsed_checked_typescript_script(
        "class Box {\n\
           value: number;\n\
         }\n\
         function read(box: Box, list: any) {\n\
           let current = 0;\n\
           let restObject = box;\n\
           let second = 0;\n\
           let restList = list;\n\
           ({ value: current = 1, ...restObject } = box);\n\
           [, second = 2, ...restList] = list;\n\
           return second;\n\
         }\n",
    );
    let box_symbol = bound
        .resolve_symbol(bound.root_scope, "Box")
        .expect("class symbol should bind");
    let lowered = lower_frontend_function_to_hir(
        &source,
        &parsed,
        &checked,
        "read",
        &[FrontendMemberSlotBinding::property(
            box_symbol,
            "value",
            ReceiverPropertyProofKind::ClassDataProperty,
            ReceiverMethodSlotGuard::new(312, ReceiverMethodSlotGuardKind::ClassDataPropertySlot),
        )],
    )
    .expect("destructuring assignment defaults and rest targets should lower");
    let constants = lowered
        .hir
        .blocks
        .iter()
        .flat_map(|block| block.operations.iter())
        .filter_map(|operation| match operation.kind {
            HirOperationKind::ConstantI32(value) => operation.result.map(|result| (result, value)),
            _ => None,
        })
        .collect::<BTreeMap<_, _>>();
    let helper_calls = lowered
        .hir
        .blocks
        .iter()
        .flat_map(|block| block.operations.iter())
        .filter_map(|operation| match operation.kind {
            HirOperationKind::Call {
                target: CallTarget::RuntimeHelper(helper),
                abi,
                ref args,
                host_wait: None,
            } => Some((helper, abi, args.clone())),
            _ => None,
        })
        .collect::<Vec<_>>();

    assert!(
        lowered
            .hir
            .blocks
            .iter()
            .flat_map(|block| block.operations.iter())
            .any(|operation| {
                matches!(
                    operation.kind,
                    HirOperationKind::LoadLocation {
                        base,
                        location: MemoryLocation::Field(field_id),
                    } if base == ValueId::new(1) && field_id == FieldId::new(312)
                )
            })
    );
    assert_eq!(
        helper_calls
            .iter()
            .filter(|(helper, abi, args)| {
                *helper == FRONTEND_RUNTIME_HELPER_IS_UNDEFINED
                    && *abi == CallAbi::RuntimeNoSafepoint
                    && args.len() == 1
            })
            .count(),
        2
    );
    assert!(helper_calls.iter().any(|(helper, abi, args)| {
        *helper == FRONTEND_RUNTIME_HELPER_OBJECT_REST
            && *abi == CallAbi::RuntimeSafepoint
            && args.len() == 2
            && args[0] == ValueId::new(1)
    }));
    let array_rest_call = helper_calls
        .iter()
        .find(|(helper, abi, args)| {
            *helper == FRONTEND_RUNTIME_HELPER_ARRAY_REST
                && *abi == CallAbi::RuntimeSafepoint
                && args.len() == 2
                && args[0] == ValueId::new(2)
        })
        .expect("array rest helper call should be emitted for destructuring assignment");
    assert_eq!(constants.get(&array_rest_call.2[1]).copied(), Some(2));

    let mir = lower_hir_to_mir(&lowered.hir)
        .expect("destructuring assignment defaults/rest HIR should lower to MIR");
    assert!(
        mir.blocks.iter().any(|block| {
            block.instructions.iter().any(|instruction| {
                matches!(
                    instruction.kind,
                    MirInstructionKind::Call { target: CallTarget::RuntimeHelper(helper), .. }
                        if helper == FRONTEND_RUNTIME_HELPER_OBJECT_REST
                            || helper == FRONTEND_RUNTIME_HELPER_ARRAY_REST
                            || helper == FRONTEND_RUNTIME_HELPER_IS_UNDEFINED
                )
            })
        }),
        "default/rest helper calls should survive HIR to MIR lowering"
    );
}

#[test]
fn frontend_fixed_shape_indexing_emits_explicit_bounds_checks_for_loads_and_stores() {
    let (source, parsed, _, checked) = parsed_checked_typescript_script(
        "function write(values: [number, number], next: number) {\n\
           values[0] = next;\n\
           return values[0];\n\
         }\n",
    );
    let lowered = lower_frontend_function_to_hir(&source, &parsed, &checked, "write", &[])
        .expect("fixed-shape computed indexing should lower");

    let bounds_checks = lowered
        .hir
        .blocks
        .iter()
        .flat_map(|block| &block.operations)
        .filter_map(|operation| match operation.kind {
            HirOperationKind::CheckBounds { index, length } => Some((index, length)),
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(bounds_checks.len(), 2, "{:#?}", lowered.hir.blocks);

    let constants = lowered
        .hir
        .blocks
        .iter()
        .flat_map(|block| &block.operations)
        .filter_map(|operation| match operation.kind {
            HirOperationKind::ConstantI32(value) => operation.result.map(|result| (result, value)),
            _ => None,
        })
        .collect::<BTreeMap<_, _>>();
    for (index, length) in bounds_checks {
        assert_eq!(constants.get(&index), Some(&0));
        assert_eq!(constants.get(&length), Some(&2));
    }
}

#[test]
fn frontend_emitted_fixed_shape_bounds_checks_feed_mir_elision() {
    let (source, parsed, _, checked) = parsed_checked_typescript_script(
        "function read(values: [number, number]) {\n\
           return values[0] + values[1];\n\
         }\n",
    );
    let lowered = lower_frontend_function_to_hir(&source, &parsed, &checked, "read", &[])
        .expect("fixed-shape computed indexing should lower");
    let mir = lower_hir_to_mir(&lowered.hir).expect("frontend HIR should lower to MIR");
    let optimized = optimize_mir(&mir).expect("frontend MIR bounds checks should optimize");

    assert_eq!(optimized.summary.elided_bounds_checks, 2);
    assert!(
        optimized
            .function
            .blocks
            .iter()
            .flat_map(|block| &block.instructions)
            .all(|instruction| !matches!(instruction.kind, MirInstructionKind::CheckBounds { .. })),
        "{:#?}",
        optimized.function.blocks
    );
}

#[test]
fn frontend_runtime_length_indexing_uses_dedicated_element_helpers_and_bounds_checks() {
    let (source, parsed, _, checked) = parsed_checked_typescript_script(
        "function read(values: number[], bytes: Uint8Array, i: number) {\n\
           return values[i] + values[0] + bytes[i] + bytes[0];\n\
         }\n",
    );
    let lowered = lower_frontend_function_to_hir(&source, &parsed, &checked, "read", &[])
        .expect("runtime-length indexing should lower");

    let helper_calls = lowered
        .hir
        .blocks
        .iter()
        .flat_map(|block| &block.operations)
        .filter_map(|operation| match &operation.kind {
            HirOperationKind::Call {
                target: CallTarget::RuntimeHelper(helper),
                abi,
                args,
                ..
            } => Some((*helper, *abi, args.clone(), operation.result)),
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(
        helper_calls
            .iter()
            .filter(|(helper, abi, args, _)| {
                *helper == FRONTEND_RUNTIME_HELPER_LOAD_ARRAY_ELEMENT
                    && *abi == CallAbi::RuntimeSafepoint
                    && args.len() == 2
                    && args[0] == ValueId::new(1)
            })
            .count(),
        2
    );
    assert_eq!(
        helper_calls
            .iter()
            .filter(|(helper, abi, args, _)| {
                *helper == FRONTEND_RUNTIME_HELPER_LOAD_TYPED_ARRAY_ELEMENT
                    && *abi == CallAbi::RuntimeSafepoint
                    && args.len() == 2
                    && args[0] == ValueId::new(2)
            })
            .count(),
        2
    );
    assert!(
        helper_calls.iter().all(|(helper, _, _, _)| {
            *helper != FRONTEND_RUNTIME_HELPER_LOAD_NAMED_PROPERTY
                && *helper != FRONTEND_RUNTIME_HELPER_STORE_NAMED_PROPERTY
        }),
        "{:#?}",
        helper_calls
    );
    assert_eq!(
        helper_calls
            .iter()
            .filter(|(helper, abi, args, _)| {
                *helper == FRONTEND_RUNTIME_HELPER_ARRAY_LENGTH
                    && *abi == CallAbi::RuntimeNoSafepoint
                    && args == &vec![ValueId::new(1)]
            })
            .count(),
        2
    );
    assert_eq!(
        helper_calls
            .iter()
            .filter(|(helper, abi, args, _)| {
                *helper == FRONTEND_RUNTIME_HELPER_TYPED_ARRAY_LENGTH
                    && *abi == CallAbi::RuntimeNoSafepoint
                    && args == &vec![ValueId::new(2)]
            })
            .count(),
        2
    );

    let bounds_checks = lowered
        .hir
        .blocks
        .iter()
        .flat_map(|block| &block.operations)
        .filter_map(|operation| match operation.kind {
            HirOperationKind::CheckBounds { index, length } => Some((index, length)),
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(bounds_checks.len(), 4, "{:#?}", lowered.hir.blocks);

    let array_lengths = helper_calls
        .iter()
        .filter_map(|(helper, _, _, result)| {
            (*helper == FRONTEND_RUNTIME_HELPER_ARRAY_LENGTH)
                .then_some(result.expect("length helper should produce a value"))
        })
        .collect::<BTreeSet<_>>();
    let typed_lengths = helper_calls
        .iter()
        .filter_map(|(helper, _, _, result)| {
            (*helper == FRONTEND_RUNTIME_HELPER_TYPED_ARRAY_LENGTH)
                .then_some(result.expect("length helper should produce a value"))
        })
        .collect::<BTreeSet<_>>();
    let constants = lowered
        .hir
        .blocks
        .iter()
        .flat_map(|block| &block.operations)
        .filter_map(|operation| match operation.kind {
            HirOperationKind::ConstantI32(value) => operation.result.map(|result| (result, value)),
            _ => None,
        })
        .collect::<BTreeMap<_, _>>();
    assert!(bounds_checks.iter().any(|(index, length)| {
        constants.get(index) == Some(&0) && array_lengths.contains(length)
    }));
    assert!(
        bounds_checks
            .iter()
            .any(|(index, length)| { *index == ValueId::new(3) && array_lengths.contains(length) })
    );
    assert!(bounds_checks.iter().any(|(index, length)| {
        constants.get(index) == Some(&0) && typed_lengths.contains(length)
    }));
    assert!(
        bounds_checks
            .iter()
            .any(|(index, length)| { *index == ValueId::new(3) && typed_lengths.contains(length) })
    );
}

#[test]
fn frontend_runtime_length_indexed_stores_use_dedicated_element_helpers() {
    let (source, parsed, _, checked) = parsed_checked_typescript_script(
        "function write(values: number[], bytes: Uint8Array, i: number, next: number) {\n\
           values[i] = next;\n\
           bytes[i] = next;\n\
           return values[i] + bytes[i];\n\
         }\n",
    );
    let lowered = lower_frontend_function_to_hir(&source, &parsed, &checked, "write", &[])
        .expect("runtime-length indexed stores should lower");

    let helper_calls = lowered
        .hir
        .blocks
        .iter()
        .flat_map(|block| &block.operations)
        .filter_map(|operation| match &operation.kind {
            HirOperationKind::Call {
                target: CallTarget::RuntimeHelper(helper),
                abi,
                args,
                ..
            } => Some((*helper, *abi, args.clone(), operation.result)),
            _ => None,
        })
        .collect::<Vec<_>>();

    assert_eq!(
        helper_calls
            .iter()
            .filter(|(helper, abi, args, _)| {
                *helper == FRONTEND_RUNTIME_HELPER_STORE_ARRAY_ELEMENT
                    && *abi == CallAbi::RuntimeSafepoint
                    && args.len() == 3
                    && args[0] == ValueId::new(1)
            })
            .count(),
        1
    );
    assert_eq!(
        helper_calls
            .iter()
            .filter(|(helper, abi, args, _)| {
                *helper == FRONTEND_RUNTIME_HELPER_STORE_TYPED_ARRAY_ELEMENT
                    && *abi == CallAbi::RuntimeSafepoint
                    && args.len() == 3
                    && args[0] == ValueId::new(2)
            })
            .count(),
        1
    );
    assert_eq!(
        helper_calls
            .iter()
            .filter(|(helper, abi, args, _)| {
                *helper == FRONTEND_RUNTIME_HELPER_LOAD_ARRAY_ELEMENT
                    && *abi == CallAbi::RuntimeSafepoint
                    && args.len() == 2
                    && args[0] == ValueId::new(1)
            })
            .count(),
        1
    );
    assert_eq!(
        helper_calls
            .iter()
            .filter(|(helper, abi, args, _)| {
                *helper == FRONTEND_RUNTIME_HELPER_LOAD_TYPED_ARRAY_ELEMENT
                    && *abi == CallAbi::RuntimeSafepoint
                    && args.len() == 2
                    && args[0] == ValueId::new(2)
            })
            .count(),
        1
    );
    assert!(
        helper_calls.iter().all(|(helper, _, _, _)| {
            *helper != FRONTEND_RUNTIME_HELPER_LOAD_NAMED_PROPERTY
                && *helper != FRONTEND_RUNTIME_HELPER_STORE_NAMED_PROPERTY
        }),
        "{:#?}",
        helper_calls
    );

    let bounds_checks = lowered
        .hir
        .blocks
        .iter()
        .flat_map(|block| &block.operations)
        .filter(|operation| matches!(operation.kind, HirOperationKind::CheckBounds { .. }))
        .count();
    assert_eq!(bounds_checks, 4, "{:#?}", lowered.hir.blocks);
}

#[test]
fn frontend_runtime_length_bounds_checks_survive_mir_lowering() {
    let (source, parsed, _, checked) = parsed_checked_typescript_script(
        "function read(values: number[], bytes: Uint8Array, i: number) {\n\
           return values[i] + bytes[i];\n\
         }\n",
    );
    let lowered = lower_frontend_function_to_hir(&source, &parsed, &checked, "read", &[])
        .expect("runtime-length indexing should lower");
    let mir = lower_hir_to_mir(&lowered.hir).expect("runtime-length HIR should lower to MIR");
    let optimized = optimize_mir(&mir).expect("runtime-length MIR should optimize");

    assert_eq!(optimized.summary.elided_bounds_checks, 0);
    assert_eq!(
        optimized
            .function
            .blocks
            .iter()
            .flat_map(|block| &block.instructions)
            .filter(|instruction| matches!(
                instruction.kind,
                MirInstructionKind::CheckBounds { .. }
            ))
            .count(),
        2
    );
}

#[test]
fn frontend_member_property_assignment_lowering_emits_real_field_stores() {
    let (source, parsed, bound, checked) = parsed_checked_typescript_script(
        "class Box {\n\
           value: number;\n\
         }\n\
         function write(box: Box, next: number) {\n\
           box.value = next;\n\
           return box.value;\n\
         }\n",
    );
    let box_symbol = bound
        .resolve_symbol(bound.root_scope, "Box")
        .expect("class symbol should bind");
    let lowered = lower_frontend_function_to_hir(
        &source,
        &parsed,
        &checked,
        "write",
        &[FrontendMemberSlotBinding::property(
            box_symbol,
            "value",
            ReceiverPropertyProofKind::ClassDataProperty,
            ReceiverMethodSlotGuard::new(79, ReceiverMethodSlotGuardKind::ClassDataPropertySlot),
        )],
    )
    .expect("frontend property assignment should lower");

    assert!(lowered.call_sites.is_empty(), "{:#?}", lowered.call_sites);
    assert!(matches!(
        lowered.hir.blocks[0].operations[2].kind,
        HirOperationKind::StoreLocation {
            base,
            location: MemoryLocation::Field(field_id),
            value,
            edge_kind: HeapEdgeKind::TaggedValue,
        } if base == ValueId::new(1) && field_id == FieldId::new(79) && value == ValueId::new(2)
    ));
    assert_eq!(
        lowered.hir.blocks[0].operations[2].effects.barrier,
        WriteBarrierPlan::PreAndPost
    );
    assert!(matches!(
        lowered.hir.blocks[0].operations[3].kind,
        HirOperationKind::LoadLocation {
            base,
            location: MemoryLocation::Field(field_id),
        } if base == ValueId::new(1) && field_id == FieldId::new(79)
    ));
}

#[test]
fn frontend_nullish_coalescing_lowering_emits_nullish_helper_branches() {
    let (source, parsed, _, checked) = parsed_checked_typescript_script(
        "function select(value: any, fallback: number) {\n\
           return value ?? fallback;\n\
         }\n",
    );
    let lowered = lower_frontend_function_to_hir(&source, &parsed, &checked, "select", &[])
        .expect("nullish coalescing should lower through an explicit nullish helper");

    assert!(matches!(
        lowered.hir.blocks[0].operations[2].kind,
        HirOperationKind::Call {
            target: CallTarget::RuntimeHelper(helper),
            abi: CallAbi::RuntimeNoSafepoint,
            ref args,
            host_wait: None,
        } if helper == FRONTEND_RUNTIME_HELPER_IS_NULLISH && args == &vec![ValueId::new(1)]
    ));
    assert!(matches!(
        lowered.hir.blocks[0].terminator.kind,
        HirTerminatorKind::Branch {
            condition,
            then_target,
            else_target,
        } if condition == ValueId::new(3)
            && then_target == BlockId::new(1)
            && else_target == BlockId::new(2)
    ));
    assert!(matches!(
        lowered.hir.blocks[3].operations[0].kind,
        HirOperationKind::MergeValue { ref inputs }
            if inputs == &vec![
                (BlockId::new(1), ValueId::new(2)),
                (BlockId::new(2), ValueId::new(1)),
            ]
    ));
    assert!(matches!(
        lowered.hir.blocks[3].terminator.kind,
        HirTerminatorKind::Return { value: Some(result) } if result == ValueId::new(4)
    ));
}

#[test]
fn frontend_property_logical_or_assignment_lowering_preserves_direct_slot_fast_paths() {
    let (_source, parsed, bound, checked) = parsed_checked_typescript_script(
        "class Box {\n\
           value: number;\n\
         }\n\
          function fill(box: Box, next: number) {\n\
           box.value ||= next;\n\
           return box.value;\n\
          }\n",
    );
    let box_symbol = bound
        .resolve_symbol(bound.root_scope, "Box")
        .expect("class symbol should bind");
    let lowered = lower_frontend_function_to_hir(
        &_source,
        &parsed,
        &checked,
        "fill",
        &[FrontendMemberSlotBinding::property(
            box_symbol,
            "value",
            ReceiverPropertyProofKind::ClassDataProperty,
            ReceiverMethodSlotGuard::new(191, ReceiverMethodSlotGuardKind::ClassDataPropertySlot),
        )],
    )
    .expect("logical-or property assignment should lower through direct slot fast paths");

    assert!(matches!(
        lowered.hir.blocks[0].operations[2].kind,
        HirOperationKind::LoadLocation {
            base,
            location: MemoryLocation::Field(field_id),
        } if base == ValueId::new(1) && field_id == FieldId::new(191)
    ));
    assert!(matches!(
        lowered.hir.blocks[0].terminator.kind,
        HirTerminatorKind::Branch {
            condition,
            then_target,
            else_target,
        } if condition == ValueId::new(3)
            && then_target == BlockId::new(2)
            && else_target == BlockId::new(1)
    ));
    assert!(lowered.hir.blocks.iter().any(|block| {
        block.operations.iter().any(|operation| {
            matches!(
                operation.kind,
                HirOperationKind::StoreLocation {
                    base,
                    location: MemoryLocation::Field(field_id),
                    value,
                    edge_kind: HeapEdgeKind::TaggedValue,
                } if base == ValueId::new(1)
                    && field_id == FieldId::new(191)
                    && value == ValueId::new(2)
            )
        })
    }));
    assert!(lowered.hir.blocks.iter().any(|block| {
        block.operations.iter().any(|operation| {
            matches!(
                operation.kind,
                HirOperationKind::LoadLocation {
                    base,
                    location: MemoryLocation::Field(field_id),
                } if base == ValueId::new(1) && field_id == FieldId::new(191)
            )
        })
    }));
}

#[test]
fn frontend_identifier_nullish_assignment_lowering_merges_updated_locals() {
    let (source, parsed, _, checked) = parsed_checked_typescript_script(
        "function fill(value: any, fallback: number) {\n\
           value ??= fallback;\n\
           return value;\n\
         }\n",
    );
    let lowered = lower_frontend_function_to_hir(&source, &parsed, &checked, "fill", &[])
        .expect("nullish assignment should lower through helper-driven branch merges");

    assert!(matches!(
        lowered.hir.blocks[0].operations[2].kind,
        HirOperationKind::Call {
            target: CallTarget::RuntimeHelper(helper),
            abi: CallAbi::RuntimeNoSafepoint,
            ref args,
            host_wait: None,
        } if helper == FRONTEND_RUNTIME_HELPER_IS_NULLISH && args == &vec![ValueId::new(1)]
    ));
    let merge_inputs = lowered.hir.blocks[3]
        .operations
        .iter()
        .filter_map(|operation| match &operation.kind {
            HirOperationKind::MergeValue { inputs } => Some(inputs.clone()),
            _ => None,
        })
        .collect::<Vec<_>>();
    assert!(
        merge_inputs.iter().any(|inputs| inputs
            == &vec![
                (BlockId::new(1), ValueId::new(2)),
                (BlockId::new(2), ValueId::new(1))
            ]),
        "nullish assignment should merge both the local binding and expression result: {merge_inputs:?}"
    );
    assert!(matches!(
        lowered.hir.blocks[3].terminator.kind,
        HirTerminatorKind::Return { value: Some(result) } if result == ValueId::new(4)
    ));
}

#[test]
fn frontend_property_lowering_rejects_incompatible_slot_guard_kinds() {
    let (source, parsed, bound, checked) = parsed_checked_typescript_script(
        "class Box {\n\
           value: number;\n\
         }\n\
         function read(box: Box) {\n\
           return box.value;\n\
         }\n",
    );
    let box_symbol = bound
        .resolve_symbol(bound.root_scope, "Box")
        .expect("class symbol should bind");
    let error = lower_frontend_function_to_hir(
        &source,
        &parsed,
        &checked,
        "read",
        &[FrontendMemberSlotBinding::property(
            box_symbol,
            "value",
            ReceiverPropertyProofKind::ClassDataProperty,
            ReceiverMethodSlotGuard::new(211, ReceiverMethodSlotGuardKind::ClassMethodSlot),
        )],
    )
    .expect_err("property lowering should reject mismatched slot-guard kinds");

    match error {
        FrontendLoweringError::MissingMemberSlotBinding {
            receiver_type,
            member_name,
            ..
        } => {
            assert_eq!(receiver_type, box_symbol);
            assert_eq!(member_name, "value");
        }
        other => panic!("unexpected lowering error: {other:?}"),
    }
}

#[test]
fn frontend_property_load_lowering_handles_joined_receiver_aliases() {
    let (source, parsed, bound, checked) = parsed_checked_typescript_script(
        "class Box {\n\
           value: number;\n\
         }\n\
         function read(primary: Box, fallback: Box, flag: number) {\n\
           let selected: Box = primary;\n\
           if (flag) {\n\
             selected = fallback;\n\
           }\n\
           return selected.value;\n\
         }\n",
    );
    let box_symbol = bound
        .resolve_symbol(bound.root_scope, "Box")
        .expect("class symbol should bind");
    let lowered = lower_frontend_function_to_hir(
        &source,
        &parsed,
        &checked,
        "read",
        &[FrontendMemberSlotBinding::property(
            box_symbol,
            "value",
            ReceiverPropertyProofKind::ClassDataProperty,
            ReceiverMethodSlotGuard::new(83, ReceiverMethodSlotGuardKind::ClassDataPropertySlot),
        )],
    )
    .expect("joined property load should lower");

    assert!(lowered.call_sites.is_empty(), "{:#?}", lowered.call_sites);
    assert!(matches!(
        lowered.hir.blocks[2].operations[0].kind,
        HirOperationKind::MergeValue { ref inputs }
            if inputs == &vec![
                (BlockId::new(0), ValueId::new(1)),
                (BlockId::new(1), ValueId::new(2)),
            ]
    ));
    assert!(lowered.hir.blocks.iter().any(|block| {
        block.operations.iter().any(|operation| {
            matches!(
                operation.kind,
                HirOperationKind::LoadLocation {
                    base,
                    location: MemoryLocation::Field(field_id),
                } if base == ValueId::new(4) && field_id == FieldId::new(83)
            )
        })
    }));
}

#[test]
fn frontend_switch_property_load_lowering_handles_fallthrough_merges() {
    let (source, parsed, bound, checked) = parsed_checked_typescript_script(
        "class Box {\n\
           value: number;\n\
         }\n\
         function read(primary: Box, fallback: Box, mode: number) {\n\
           let selected: Box = primary;\n\
           switch (mode) {\n\
             case 0:\n\
               selected = fallback;\n\
             case 1:\n\
               return selected.value;\n\
             default:\n\
               return mode;\n\
           }\n\
         }\n",
    );
    let box_symbol = bound
        .resolve_symbol(bound.root_scope, "Box")
        .expect("class symbol should bind");
    let lowered = lower_frontend_function_to_hir(
        &source,
        &parsed,
        &checked,
        "read",
        &[FrontendMemberSlotBinding::property(
            box_symbol,
            "value",
            ReceiverPropertyProofKind::ClassDataProperty,
            ReceiverMethodSlotGuard::new(107, ReceiverMethodSlotGuardKind::ClassDataPropertySlot),
        )],
    )
    .expect("switch property load should lower");

    assert!(lowered.call_sites.is_empty(), "{:#?}", lowered.call_sites);
    let hir_merges = hir_merge_results(&lowered.hir);
    assert!(!hir_merges.is_empty());
    assert!(lowered.hir.blocks.iter().any(|block| {
        block.operations.iter().any(|operation| {
            matches!(
                operation.kind,
                HirOperationKind::LoadLocation {
                    base,
                    location: MemoryLocation::Field(field_id),
                } if hir_merges.contains(&base) && field_id == FieldId::new(107)
            )
        })
    }));

    let mir = lower_hir_to_mir(&lowered.hir).expect("switch property HIR should lower to MIR");
    let mir_merges = mir_merge_results(&mir);
    assert!(!mir_merges.is_empty());
    assert!(mir.blocks.iter().any(|block| {
        block.instructions.iter().any(|instruction| {
            matches!(
                instruction.kind,
                MirInstructionKind::LoadLocation {
                    base,
                    location: MemoryLocation::Field(field_id),
                } if mir_merges.contains(&base) && field_id == FieldId::new(107)
            )
        })
    }));
}

#[test]
fn frontend_do_while_property_load_lowering_threads_loop_carried_aliases() {
    let (source, parsed, bound, checked) = parsed_checked_typescript_script(
        "class Box {\n\
           value: number;\n\
         }\n\
         function read(primary: Box, fallback: Box, flag: number) {\n\
           let selected: Box = primary;\n\
           do {\n\
             if (flag) {\n\
               selected = fallback;\n\
             }\n\
           } while (flag);\n\
           return selected.value;\n\
         }\n",
    );
    let box_symbol = bound
        .resolve_symbol(bound.root_scope, "Box")
        .expect("class symbol should bind");
    let lowered = lower_frontend_function_to_hir(
        &source,
        &parsed,
        &checked,
        "read",
        &[FrontendMemberSlotBinding::property(
            box_symbol,
            "value",
            ReceiverPropertyProofKind::ClassDataProperty,
            ReceiverMethodSlotGuard::new(113, ReceiverMethodSlotGuardKind::ClassDataPropertySlot),
        )],
    )
    .expect("do-while property load should lower");

    assert!(lowered.call_sites.is_empty(), "{:#?}", lowered.call_sites);
    let hir_merges = hir_merge_results(&lowered.hir);
    assert!(!hir_merges.is_empty());
    assert!(lowered.hir.blocks.iter().any(|block| {
        block.operations.iter().any(|operation| {
            matches!(
                operation.kind,
                HirOperationKind::LoadLocation {
                    base,
                    location: MemoryLocation::Field(field_id),
                } if hir_merges.contains(&base) && field_id == FieldId::new(113)
            )
        })
    }));

    let mir = lower_hir_to_mir(&lowered.hir).expect("do-while property HIR should lower to MIR");
    let mir_merges = mir_merge_results(&mir);
    assert!(!mir_merges.is_empty());
    assert!(mir.blocks.iter().any(|block| {
        block.instructions.iter().any(|instruction| {
            matches!(
                instruction.kind,
                MirInstructionKind::LoadLocation {
                    base,
                    location: MemoryLocation::Field(field_id),
                } if mir_merges.contains(&base) && field_id == FieldId::new(113)
            )
        })
    }));
}

#[test]
fn frontend_do_while_property_load_lowering_threads_loop_carried_destructuring_assignments() {
    let (source, parsed, bound, checked) = parsed_checked_typescript_script(
        "class Box {\n\
           value: number;\n\
         }\n\
         interface Holder {\n\
           box: Box;\n\
         }\n\
         function read(primary: Holder, fallback: Holder, flag: number) {\n\
           let selected: Box = primary.box;\n\
           do {\n\
             if (flag) {\n\
               ({ box: selected } = fallback);\n\
             }\n\
           } while (flag);\n\
           return selected.value;\n\
         }\n",
    );
    let box_symbol = bound
        .resolve_symbol(bound.root_scope, "Box")
        .expect("class symbol should bind");
    let holder_symbol = bound
        .resolve_symbol(bound.root_scope, "Holder")
        .expect("interface symbol should bind");
    let lowered = lower_frontend_function_to_hir(
        &source,
        &parsed,
        &checked,
        "read",
        &[
            FrontendMemberSlotBinding::property(
                holder_symbol,
                "box",
                ReceiverPropertyProofKind::InterfaceDataProperty,
                ReceiverMethodSlotGuard::new(
                    318,
                    ReceiverMethodSlotGuardKind::InterfaceDataPropertySlot,
                ),
            ),
            FrontendMemberSlotBinding::property(
                box_symbol,
                "value",
                ReceiverPropertyProofKind::ClassDataProperty,
                ReceiverMethodSlotGuard::new(
                    317,
                    ReceiverMethodSlotGuardKind::ClassDataPropertySlot,
                ),
            ),
        ],
    )
    .expect("do-while property load with destructuring assignment should lower");

    assert!(lowered.call_sites.is_empty(), "{:#?}", lowered.call_sites);
    let hir_merges = hir_merge_results(&lowered.hir);
    assert!(!hir_merges.is_empty());
    assert!(lowered.hir.blocks.iter().any(|block| {
        block.operations.iter().any(|operation| {
            matches!(
                operation.kind,
                HirOperationKind::LoadLocation {
                    base,
                    location: MemoryLocation::Field(field_id),
                } if hir_merges.contains(&base) && field_id == FieldId::new(317)
            )
        })
    }));

    let mir =
        lower_hir_to_mir(&lowered.hir).expect("destructuring-assignment HIR should lower to MIR");
    let mir_merges = mir_merge_results(&mir);
    assert!(!mir_merges.is_empty());
    assert!(mir.blocks.iter().any(|block| {
        block.instructions.iter().any(|instruction| {
            matches!(
                instruction.kind,
                MirInstructionKind::LoadLocation {
                    base,
                    location: MemoryLocation::Field(field_id),
                } if mir_merges.contains(&base) && field_id == FieldId::new(317)
            )
        })
    }));
}

#[test]
fn frontend_labeled_block_property_load_lowering_handles_shadowing_and_breaks() {
    let (source, parsed, bound, checked) = parsed_checked_typescript_script(
        "class Box {\n\
           value: number;\n\
         }\n\
         function read(primary: Box, fallback: Box, flag: number) {\n\
           let selected: Box = primary;\n\
           choose: {\n\
             const selected: Box = fallback;\n\
             if (flag) {\n\
               break choose;\n\
             }\n\
             return selected.value;\n\
           }\n\
           return selected.value;\n\
         }\n",
    );
    let box_symbol = bound
        .resolve_symbol(bound.root_scope, "Box")
        .expect("class symbol should bind");
    let lowered = lower_frontend_function_to_hir(
        &source,
        &parsed,
        &checked,
        "read",
        &[FrontendMemberSlotBinding::property(
            box_symbol,
            "value",
            ReceiverPropertyProofKind::ClassDataProperty,
            ReceiverMethodSlotGuard::new(119, ReceiverMethodSlotGuardKind::ClassDataPropertySlot),
        )],
    )
    .expect("labeled-block property load should lower");

    assert!(lowered.call_sites.is_empty(), "{:#?}", lowered.call_sites);
    let hir_bases = lowered
        .hir
        .blocks
        .iter()
        .flat_map(|block| {
            block
                .operations
                .iter()
                .filter_map(|operation| match operation.kind {
                    HirOperationKind::LoadLocation {
                        base,
                        location: MemoryLocation::Field(field_id),
                    } if field_id == FieldId::new(119) => Some(base),
                    _ => None,
                })
        })
        .collect::<BTreeSet<_>>();
    assert_eq!(hir_bases.len(), 2, "{hir_bases:#?}");

    let mir = lower_hir_to_mir(&lowered.hir).expect("labeled-block property HIR should lower");
    let mir_bases = mir
        .blocks
        .iter()
        .flat_map(|block| {
            block
                .instructions
                .iter()
                .filter_map(|instruction| match instruction.kind {
                    MirInstructionKind::LoadLocation {
                        base,
                        location: MemoryLocation::Field(field_id),
                    } if field_id == FieldId::new(119) => Some(base),
                    _ => None,
                })
        })
        .collect::<BTreeSet<_>>();
    assert_eq!(mir_bases.len(), 2, "{mir_bases:#?}");
}

#[test]
fn frontend_labeled_while_property_assignment_lowering_handles_backedge_merges() {
    let (source, parsed, bound, checked) = parsed_checked_typescript_script(
        "class Box {\n\
           value: number;\n\
         }\n\
         function write(primary: Box, fallback: Box, flag: number, next: number) {\n\
           let selected: Box = primary;\n\
           outer: while (flag) {\n\
             selected = fallback;\n\
             flag = 0;\n\
             continue outer;\n\
           }\n\
           selected.value = next;\n\
           return selected.value;\n\
         }\n",
    );
    let box_symbol = bound
        .resolve_symbol(bound.root_scope, "Box")
        .expect("class symbol should bind");
    let lowered = lower_frontend_function_to_hir(
        &source,
        &parsed,
        &checked,
        "write",
        &[FrontendMemberSlotBinding::property(
            box_symbol,
            "value",
            ReceiverPropertyProofKind::ClassDataProperty,
            ReceiverMethodSlotGuard::new(127, ReceiverMethodSlotGuardKind::ClassDataPropertySlot),
        )],
    )
    .expect("labeled-while property assignment should lower");

    assert!(lowered.call_sites.is_empty(), "{:#?}", lowered.call_sites);
    let hir_merges = hir_merge_results(&lowered.hir);
    assert!(!hir_merges.is_empty());
    assert!(lowered.hir.blocks.iter().any(|block| {
        block.operations.iter().any(|operation| {
            matches!(
                operation.kind,
                HirOperationKind::StoreLocation {
                    base,
                    location: MemoryLocation::Field(field_id),
                    ..
                } if hir_merges.contains(&base) && field_id == FieldId::new(127)
            )
        })
    }));
    assert!(lowered.hir.blocks.iter().any(|block| {
        block.operations.iter().any(|operation| {
            matches!(
                operation.kind,
                HirOperationKind::LoadLocation {
                    base,
                    location: MemoryLocation::Field(field_id),
                } if hir_merges.contains(&base) && field_id == FieldId::new(127)
            )
        })
    }));

    let mir = lower_hir_to_mir(&lowered.hir).expect("labeled-while property HIR should lower");
    let mir_merges = mir_merge_results(&mir);
    assert!(!mir_merges.is_empty());
    assert!(mir.blocks.iter().any(|block| {
        block.instructions.iter().any(|instruction| {
            matches!(
                instruction.kind,
                MirInstructionKind::StoreLocation {
                    base,
                    location: MemoryLocation::Field(field_id),
                    ..
                } if mir_merges.contains(&base) && field_id == FieldId::new(127)
            )
        })
    }));
    assert!(mir.blocks.iter().any(|block| {
        block.instructions.iter().any(|instruction| {
            matches!(
                instruction.kind,
                MirInstructionKind::LoadLocation {
                    base,
                    location: MemoryLocation::Field(field_id),
                } if mir_merges.contains(&base) && field_id == FieldId::new(127)
            )
        })
    }));
}

#[test]
fn frontend_property_lowering_mixes_guarded_loads_with_descriptor_boundary_helpers() {
    let (source, parsed, bound, checked) = parsed_checked_typescript_script(
        "class Box {\n\
           value: number;\n\
         }\n\
         function read(flag: number, safeBox: Box, mutatedBox: Box, key: any, descriptor: any) {\n\
           if (flag) {\n\
             return safeBox.value;\n\
           }\n\
           Reflect.defineProperty(mutatedBox, key, descriptor);\n\
           return flag;\n\
         }\n",
    );
    let box_symbol = bound
        .resolve_symbol(bound.root_scope, "Box")
        .expect("class symbol should bind");
    let lowered = lower_frontend_function_to_hir(
        &source,
        &parsed,
        &checked,
        "read",
        &[FrontendMemberSlotBinding::property(
            box_symbol,
            "value",
            ReceiverPropertyProofKind::ClassDataProperty,
            ReceiverMethodSlotGuard::new(89, ReceiverMethodSlotGuardKind::ClassDataPropertySlot),
        )],
    )
    .expect("mixed guarded-property and descriptor-boundary function should lower");

    assert!(lowered.call_sites.is_empty(), "{:#?}", lowered.call_sites);
    assert!(lowered.hir.blocks.iter().any(|block| {
        block.operations.iter().any(|operation| {
            matches!(
                operation.kind,
                HirOperationKind::LoadLocation {
                    base,
                    location: MemoryLocation::Field(field_id),
                } if base == ValueId::new(2) && field_id == FieldId::new(89)
            )
        })
    }));
    assert!(lowered.hir.blocks.iter().any(|block| {
        block.operations.iter().any(|operation| {
            matches!(
                operation.kind,
                HirOperationKind::Call {
                    target: CallTarget::RuntimeHelper(helper),
                    abi: CallAbi::RuntimeSafepoint,
                    ref args,
                    host_wait: None,
                } if helper == FRONTEND_RUNTIME_HELPER_REFLECT_DEFINE_PROPERTY
                    && args == &vec![ValueId::new(3), ValueId::new(4), ValueId::new(5)]
            )
        })
    }));
    assert!(matches!(
        lowered.hir.blocks[0].terminator.kind,
        HirTerminatorKind::Branch {
            condition,
            then_target,
            else_target,
        } if condition == ValueId::new(1)
            && then_target == BlockId::new(1)
            && else_target == BlockId::new(2)
    ));
    assert_eq!(
        source
            .text_for_span(checked.member_slot_evidence[0].span)
            .expect("member-slot evidence span should resolve")
            .trim(),
        "safeBox.value"
    );
}

#[test]
fn frontend_generic_named_member_call_lowering_uses_runtime_helpers_without_slot_bindings() {
    let (source, parsed, _, checked) = parsed_checked_typescript_script(
        "function invoke(service: any, payload: number) {\n\
           return service.ping(payload);\n\
         }\n",
    );
    let lowered = lower_frontend_function_to_hir(&source, &parsed, &checked, "invoke", &[])
        .expect("generic named-member call should lower through helper-backed property access");

    assert!(lowered.call_sites.is_empty(), "{:#?}", lowered.call_sites);
    assert!(matches!(
        lowered.hir.blocks[0].operations[2].kind,
        HirOperationKind::ConstantI32(1)
    ));
    assert!(matches!(
        lowered.hir.blocks[0].operations[3].kind,
        HirOperationKind::Call {
            target: CallTarget::RuntimeHelper(helper),
            abi: CallAbi::RuntimeSafepoint,
            ref args,
            host_wait: None,
        } if helper == FRONTEND_RUNTIME_HELPER_LOAD_NAMED_PROPERTY
            && args == &vec![ValueId::new(1), ValueId::new(3)]
    ));
    assert!(matches!(
        lowered.hir.blocks[0].operations[4].kind,
        HirOperationKind::Call {
            target: CallTarget::Indirect(callee),
            abi: CallAbi::Managed,
            ref args,
            host_wait: None,
        } if callee == ValueId::new(4) && args == &vec![ValueId::new(2)]
    ));
}

#[test]
fn frontend_member_call_lowering_preserves_guarded_calls_after_other_receiver_descriptor_helpers() {
    let (source, parsed, bound, checked) = parsed_checked_typescript_script(
        "class Service {\n\
           ping(payload: number): number { return payload; }\n\
         }\n\
         function invoke(safeService: Service, mutatedService: Service, key: any, descriptor: any, payload: number) {\n\
           Object.defineProperty(mutatedService, key, descriptor);\n\
           return safeService.ping(payload);\n\
         }\n",
    );
    let service_symbol = bound
        .resolve_symbol(bound.root_scope, "Service")
        .expect("class symbol should bind");
    let lowered = lower_frontend_function_to_hir(
        &source,
        &parsed,
        &checked,
        "invoke",
        &[FrontendMemberSlotBinding::new(
            service_symbol,
            "ping",
            ts4::frontend::ReceiverMethodProofKind::ClassMethod,
            ReceiverMethodSlotGuard::new(145, ReceiverMethodSlotGuardKind::ClassMethodSlot),
        )],
    )
    .expect("descriptor mutation on a sibling receiver should still lower guarded method calls");

    assert_eq!(lowered.call_sites.len(), 1);
    assert_eq!(
        source
            .text_for_span(lowered.call_sites[0].span())
            .expect("call-site span should resolve")
            .trim(),
        "safeService.ping"
    );
    assert!(lowered.hir.blocks.iter().any(|block| {
        block.operations.iter().any(|operation| {
            matches!(
                operation.kind,
                HirOperationKind::Call {
                    target: CallTarget::RuntimeHelper(helper),
                    abi: CallAbi::RuntimeSafepoint,
                    ref args,
                    host_wait: None,
                } if helper == FRONTEND_RUNTIME_HELPER_DEFINE_PROPERTY
                    && args.len() == 3
                    && args[0] == ValueId::new(2)
            )
        })
    }));
    assert!(lowered.hir.blocks.iter().any(|block| {
        block.operations.iter().any(|operation| {
            matches!(
                operation.kind,
                HirOperationKind::LoadLocation {
                    base,
                    location: MemoryLocation::Field(field_id),
                } if base == ValueId::new(1) && field_id == FieldId::new(145)
            )
        })
    }));
}

#[test]
fn frontend_generic_computed_member_call_lowering_uses_runtime_helpers_with_dynamic_keys() {
    let (source, parsed, _, checked) = parsed_checked_typescript_script(
        "function invoke(service: any, key: any, payload: number) {\n\
           return service[key](payload);\n\
         }\n",
    );
    let lowered = lower_frontend_function_to_hir(&source, &parsed, &checked, "invoke", &[])
        .expect("generic computed-member call should lower through helper-backed property access");

    assert!(lowered.call_sites.is_empty(), "{:#?}", lowered.call_sites);
    assert!(matches!(
        lowered.hir.blocks[0].operations[3].kind,
        HirOperationKind::Call {
            target: CallTarget::RuntimeHelper(helper),
            abi: CallAbi::RuntimeSafepoint,
            ref args,
            host_wait: None,
        } if helper == FRONTEND_RUNTIME_HELPER_LOAD_NAMED_PROPERTY
            && args == &vec![ValueId::new(1), ValueId::new(2)]
    ));
    assert!(matches!(
        lowered.hir.blocks[0].operations[4].kind,
        HirOperationKind::Call {
            target: CallTarget::Indirect(callee),
            abi: CallAbi::Managed,
            ref args,
            host_wait: None,
        } if callee == ValueId::new(4) && args == &vec![ValueId::new(3)]
    ));
}

#[test]
fn frontend_property_lowering_preserves_guarded_loads_after_other_receiver_descriptor_helpers() {
    let (source, parsed, bound, checked) = parsed_checked_typescript_script(
        "class Box {\n\
           value: number;\n\
         }\n\
         function read(flag: number, safeBox: Box, mutatedBox: Box, key: any, descriptor: any) {\n\
           if (flag) {\n\
             Reflect.defineProperty(mutatedBox, key, descriptor);\n\
           }\n\
           return safeBox.value;\n\
         }\n",
    );
    let box_symbol = bound
        .resolve_symbol(bound.root_scope, "Box")
        .expect("class symbol should bind");
    let lowered = lower_frontend_function_to_hir(
        &source,
        &parsed,
        &checked,
        "read",
        &[FrontendMemberSlotBinding::property(
            box_symbol,
            "value",
            ReceiverPropertyProofKind::ClassDataProperty,
            ReceiverMethodSlotGuard::new(151, ReceiverMethodSlotGuardKind::ClassDataPropertySlot),
        )],
    )
    .expect("descriptor mutation on a sibling receiver should still lower guarded loads");

    assert!(lowered.call_sites.is_empty(), "{:#?}", lowered.call_sites);
    assert!(lowered.hir.blocks.iter().any(|block| {
        block.operations.iter().any(|operation| {
            matches!(
                operation.kind,
                HirOperationKind::Call {
                    target: CallTarget::RuntimeHelper(helper),
                    abi: CallAbi::RuntimeSafepoint,
                    ref args,
                    host_wait: None,
                } if helper == FRONTEND_RUNTIME_HELPER_REFLECT_DEFINE_PROPERTY
                    && args.len() == 3
                    && args[0] == ValueId::new(3)
            )
        })
    }));
    assert!(lowered.hir.blocks.iter().any(|block| {
        block.operations.iter().any(|operation| {
            matches!(
                operation.kind,
                HirOperationKind::LoadLocation {
                    base,
                    location: MemoryLocation::Field(field_id),
                } if base == ValueId::new(2) && field_id == FieldId::new(151)
            )
        })
    }));
}

#[test]
fn frontend_string_literal_computed_member_call_lowering_interns_static_keys() {
    let (source, parsed, _, checked) = parsed_checked_typescript_script(
        "function invoke(service: any, payload: number) {\n\
           return service[\"ping\"](payload);\n\
         }\n",
    );
    let lowered = lower_frontend_function_to_hir(&source, &parsed, &checked, "invoke", &[]).expect(
        "string-literal computed-member call should lower through helper-backed property access",
    );

    assert!(lowered.call_sites.is_empty(), "{:#?}", lowered.call_sites);
    assert!(matches!(
        lowered.hir.blocks[0].operations[2].kind,
        HirOperationKind::ConstantI32(1)
    ));
    assert!(matches!(
        lowered.hir.blocks[0].operations[3].kind,
        HirOperationKind::Call {
            target: CallTarget::RuntimeHelper(helper),
            abi: CallAbi::RuntimeSafepoint,
            ref args,
            host_wait: None,
        } if helper == FRONTEND_RUNTIME_HELPER_LOAD_NAMED_PROPERTY
            && args == &vec![ValueId::new(1), ValueId::new(3)]
    ));
    assert!(matches!(
        lowered.hir.blocks[0].operations[4].kind,
        HirOperationKind::Call {
            target: CallTarget::Indirect(callee),
            abi: CallAbi::Managed,
            ref args,
            host_wait: None,
        } if callee == ValueId::new(4) && args == &vec![ValueId::new(2)]
    ));
}

#[test]
fn frontend_computed_property_lowering_uses_runtime_helpers_for_write_delete_and_read() {
    let (source, parsed, _, checked) = parsed_checked_typescript_script(
        "function mutate(box: any, key: any, value: number) {\n\
           box[key] = value;\n\
           delete box[key];\n\
           return box[key];\n\
         }\n",
    );
    let lowered = lower_frontend_function_to_hir(&source, &parsed, &checked, "mutate", &[])
        .expect("computed property read/write/delete should lower through runtime helpers");

    assert!(lowered.call_sites.is_empty(), "{:#?}", lowered.call_sites);
    assert!(matches!(
        lowered.hir.blocks[0].operations[3].kind,
        HirOperationKind::Call {
            target: CallTarget::RuntimeHelper(helper),
            abi: CallAbi::RuntimeSafepoint,
            ref args,
            host_wait: None,
        } if helper == FRONTEND_RUNTIME_HELPER_STORE_NAMED_PROPERTY
            && args == &vec![ValueId::new(1), ValueId::new(2), ValueId::new(3)]
    ));
    assert!(matches!(
        lowered.hir.blocks[0].operations[4].kind,
        HirOperationKind::Call {
            target: CallTarget::RuntimeHelper(helper),
            abi: CallAbi::RuntimeSafepoint,
            ref args,
            host_wait: None,
        } if helper == FRONTEND_RUNTIME_HELPER_DELETE_NAMED_PROPERTY
            && args == &vec![ValueId::new(1), ValueId::new(2)]
    ));
    assert!(matches!(
        lowered.hir.blocks[0].operations[5].kind,
        HirOperationKind::Call {
            target: CallTarget::RuntimeHelper(helper),
            abi: CallAbi::RuntimeSafepoint,
            ref args,
            host_wait: None,
        } if helper == FRONTEND_RUNTIME_HELPER_LOAD_NAMED_PROPERTY
            && args == &vec![ValueId::new(1), ValueId::new(2)]
    ));
    assert!(matches!(
        lowered.hir.blocks[0].terminator.kind,
        HirTerminatorKind::Return {
            value: Some(value)
        } if value == ValueId::new(5)
    ));
}

#[test]
fn frontend_reflect_delete_property_lowering_uses_named_property_delete_helper() {
    let (source, parsed, _, checked) = parsed_checked_typescript_script(
        "function mutate(box: any, key: any) {\n\
           return Reflect.deleteProperty(box, key);\n\
         }\n",
    );
    let lowered = lower_frontend_function_to_hir(&source, &parsed, &checked, "mutate", &[])
        .expect("Reflect.deleteProperty should lower through the named-property delete helper");

    assert!(lowered.call_sites.is_empty(), "{:#?}", lowered.call_sites);
    assert!(matches!(
        lowered.hir.blocks[0].operations[2].kind,
        HirOperationKind::Call {
            target: CallTarget::RuntimeHelper(helper),
            abi: CallAbi::RuntimeSafepoint,
            ref args,
            host_wait: None,
        } if helper == FRONTEND_RUNTIME_HELPER_DELETE_NAMED_PROPERTY
            && args == &vec![ValueId::new(1), ValueId::new(2)]
    ));
    assert!(matches!(
        lowered.hir.blocks[0].terminator.kind,
        HirTerminatorKind::Return {
            value: Some(value)
        } if value == ValueId::new(3)
    ));
}

#[test]
fn frontend_object_get_prototype_of_lowering_uses_runtime_helper() {
    let (source, parsed, _, checked) = parsed_checked_typescript_script(
        "function inspect(box: any) {\n\
           return Object.getPrototypeOf(box);\n\
         }\n",
    );
    let lowered = lower_frontend_function_to_hir(&source, &parsed, &checked, "inspect", &[])
        .expect("Object.getPrototypeOf should lower through the prototype runtime helper");

    assert!(lowered.call_sites.is_empty(), "{:#?}", lowered.call_sites);
    assert!(matches!(
        lowered.hir.blocks[0].operations[1].kind,
        HirOperationKind::Call {
            target: CallTarget::RuntimeHelper(helper),
            abi: CallAbi::RuntimeSafepoint,
            ref args,
            host_wait: None,
        } if helper == FRONTEND_RUNTIME_HELPER_OBJECT_GET_PROTOTYPE
            && args == &vec![ValueId::new(1)]
    ));
    assert!(matches!(
        lowered.hir.blocks[0].terminator.kind,
        HirTerminatorKind::Return {
            value: Some(value)
        } if value == ValueId::new(2)
    ));
}

#[test]
fn frontend_reflect_get_prototype_of_lowering_uses_runtime_helper() {
    let (source, parsed, _, checked) = parsed_checked_typescript_script(
        "function inspect(box: any) {\n\
           return Reflect.getPrototypeOf(box);\n\
         }\n",
    );
    let lowered = lower_frontend_function_to_hir(&source, &parsed, &checked, "inspect", &[])
        .expect("Reflect.getPrototypeOf should lower through the prototype runtime helper");

    assert!(lowered.call_sites.is_empty(), "{:#?}", lowered.call_sites);
    assert!(matches!(
        lowered.hir.blocks[0].operations[1].kind,
        HirOperationKind::Call {
            target: CallTarget::RuntimeHelper(helper),
            abi: CallAbi::RuntimeSafepoint,
            ref args,
            host_wait: None,
        } if helper == FRONTEND_RUNTIME_HELPER_REFLECT_GET_PROTOTYPE
            && args == &vec![ValueId::new(1)]
    ));
    assert!(matches!(
        lowered.hir.blocks[0].terminator.kind,
        HirTerminatorKind::Return {
            value: Some(value)
        } if value == ValueId::new(2)
    ));
}

#[test]
fn frontend_object_get_own_property_descriptor_lowering_uses_runtime_helper() {
    let (source, parsed, _, checked) = parsed_checked_typescript_script(
        "function inspect(box: any, key: any) {\n\
           return Object.getOwnPropertyDescriptor(box, key);\n\
         }\n",
    );
    let lowered = lower_frontend_function_to_hir(&source, &parsed, &checked, "inspect", &[])
        .expect("Object.getOwnPropertyDescriptor should lower through the descriptor helper");

    assert!(lowered.call_sites.is_empty(), "{:#?}", lowered.call_sites);
    assert!(matches!(
        lowered.hir.blocks[0].operations[2].kind,
        HirOperationKind::Call {
            target: CallTarget::RuntimeHelper(helper),
            abi: CallAbi::RuntimeSafepoint,
            ref args,
            host_wait: None,
        } if helper == FRONTEND_RUNTIME_HELPER_OBJECT_GET_OWN_PROPERTY_DESCRIPTOR
            && args == &vec![ValueId::new(1), ValueId::new(2)]
    ));
    assert!(matches!(
        lowered.hir.blocks[0].terminator.kind,
        HirTerminatorKind::Return {
            value: Some(value)
        } if value == ValueId::new(3)
    ));
}

#[test]
fn frontend_reflect_get_own_property_descriptor_lowering_uses_runtime_helper() {
    let (source, parsed, _, checked) = parsed_checked_typescript_script(
        "function inspect(box: any, key: any) {\n\
           return Reflect.getOwnPropertyDescriptor(box, key);\n\
         }\n",
    );
    let lowered = lower_frontend_function_to_hir(&source, &parsed, &checked, "inspect", &[])
        .expect("Reflect.getOwnPropertyDescriptor should lower through the descriptor helper");

    assert!(lowered.call_sites.is_empty(), "{:#?}", lowered.call_sites);
    assert!(matches!(
        lowered.hir.blocks[0].operations[2].kind,
        HirOperationKind::Call {
            target: CallTarget::RuntimeHelper(helper),
            abi: CallAbi::RuntimeSafepoint,
            ref args,
            host_wait: None,
        } if helper == FRONTEND_RUNTIME_HELPER_REFLECT_GET_OWN_PROPERTY_DESCRIPTOR
            && args == &vec![ValueId::new(1), ValueId::new(2)]
    ));
    assert!(matches!(
        lowered.hir.blocks[0].terminator.kind,
        HirTerminatorKind::Return {
            value: Some(value)
        } if value == ValueId::new(3)
    ));
}

#[test]
fn frontend_object_get_own_property_descriptors_lowering_uses_runtime_helper() {
    let (source, parsed, _, checked) = parsed_checked_typescript_script(
        "function inspect(box: any) {\n\
           return Object.getOwnPropertyDescriptors(box);\n\
         }\n",
    );
    let lowered = lower_frontend_function_to_hir(&source, &parsed, &checked, "inspect", &[])
        .expect("Object.getOwnPropertyDescriptors should lower through the descriptor helper");

    assert!(lowered.call_sites.is_empty(), "{:#?}", lowered.call_sites);
    assert!(matches!(
        lowered.hir.blocks[0].operations[1].kind,
        HirOperationKind::Call {
            target: CallTarget::RuntimeHelper(helper),
            abi: CallAbi::RuntimeSafepoint,
            ref args,
            host_wait: None,
        } if helper == FRONTEND_RUNTIME_HELPER_OBJECT_GET_OWN_PROPERTY_DESCRIPTORS
            && args == &vec![ValueId::new(1)]
    ));
    assert!(matches!(
        lowered.hir.blocks[0].terminator.kind,
        HirTerminatorKind::Return {
            value: Some(value)
        } if value == ValueId::new(2)
    ));
}

#[test]
fn frontend_reflect_get_lowering_supplies_default_receiver() {
    let (source, parsed, _, checked) = parsed_checked_typescript_script(
        "function inspect(box: any, key: any) {\n\
           return Reflect.get(box, key);\n\
         }\n",
    );
    let lowered = lower_frontend_function_to_hir(&source, &parsed, &checked, "inspect", &[])
        .expect("Reflect.get should lower through the runtime helper with a default receiver");

    assert!(lowered.call_sites.is_empty(), "{:#?}", lowered.call_sites);
    assert!(matches!(
        lowered.hir.blocks[0].operations[2].kind,
        HirOperationKind::Call {
            target: CallTarget::RuntimeHelper(helper),
            abi: CallAbi::RuntimeSafepoint,
            ref args,
            host_wait: None,
        } if helper == FRONTEND_RUNTIME_HELPER_REFLECT_GET
            && args == &vec![ValueId::new(1), ValueId::new(2), ValueId::new(1)]
    ));
}

#[test]
fn frontend_reflect_get_lowering_preserves_explicit_receiver() {
    let (source, parsed, _, checked) = parsed_checked_typescript_script(
        "function inspect(box: any, key: any, receiver: any) {\n\
           return Reflect.get(box, key, receiver);\n\
         }\n",
    );
    let lowered = lower_frontend_function_to_hir(&source, &parsed, &checked, "inspect", &[])
        .expect("Reflect.get should lower through the runtime helper with an explicit receiver");

    assert!(lowered.call_sites.is_empty(), "{:#?}", lowered.call_sites);
    assert!(matches!(
        lowered.hir.blocks[0].operations[3].kind,
        HirOperationKind::Call {
            target: CallTarget::RuntimeHelper(helper),
            abi: CallAbi::RuntimeSafepoint,
            ref args,
            host_wait: None,
        } if helper == FRONTEND_RUNTIME_HELPER_REFLECT_GET
            && args == &vec![ValueId::new(1), ValueId::new(2), ValueId::new(3)]
    ));
}

#[test]
fn frontend_reflect_set_lowering_supplies_default_receiver() {
    let (source, parsed, _, checked) = parsed_checked_typescript_script(
        "function mutate(box: any, key: any, value: any) {\n\
           return Reflect.set(box, key, value);\n\
         }\n",
    );
    let lowered = lower_frontend_function_to_hir(&source, &parsed, &checked, "mutate", &[])
        .expect("Reflect.set should lower through the runtime helper with a default receiver");

    assert!(lowered.call_sites.is_empty(), "{:#?}", lowered.call_sites);
    assert!(matches!(
        lowered.hir.blocks[0].operations[3].kind,
        HirOperationKind::Call {
            target: CallTarget::RuntimeHelper(helper),
            abi: CallAbi::RuntimeSafepoint,
            ref args,
            host_wait: None,
        } if helper == FRONTEND_RUNTIME_HELPER_REFLECT_SET
            && args == &vec![ValueId::new(1), ValueId::new(2), ValueId::new(3), ValueId::new(1)]
    ));
}

#[test]
fn frontend_reflect_set_lowering_preserves_explicit_receiver() {
    let (source, parsed, _, checked) = parsed_checked_typescript_script(
        "function mutate(box: any, key: any, value: any, receiver: any) {\n\
           return Reflect.set(box, key, value, receiver);\n\
         }\n",
    );
    let lowered = lower_frontend_function_to_hir(&source, &parsed, &checked, "mutate", &[])
        .expect("Reflect.set should lower through the runtime helper with an explicit receiver");

    assert!(lowered.call_sites.is_empty(), "{:#?}", lowered.call_sites);
    assert!(matches!(
        lowered.hir.blocks[0].operations[4].kind,
        HirOperationKind::Call {
            target: CallTarget::RuntimeHelper(helper),
            abi: CallAbi::RuntimeSafepoint,
            ref args,
            host_wait: None,
        } if helper == FRONTEND_RUNTIME_HELPER_REFLECT_SET
            && args == &vec![ValueId::new(1), ValueId::new(2), ValueId::new(3), ValueId::new(4)]
    ));
}

#[test]
fn frontend_reflect_has_lowering_uses_runtime_helper() {
    let (source, parsed, _, checked) = parsed_checked_typescript_script(
        "function inspect(box: any, key: any) {\n\
           return Reflect.has(box, key);\n\
         }\n",
    );
    let lowered = lower_frontend_function_to_hir(&source, &parsed, &checked, "inspect", &[])
        .expect("Reflect.has should lower through the runtime helper");

    assert!(lowered.call_sites.is_empty(), "{:#?}", lowered.call_sites);
    assert!(matches!(
        lowered.hir.blocks[0].operations[2].kind,
        HirOperationKind::Call {
            target: CallTarget::RuntimeHelper(helper),
            abi: CallAbi::RuntimeSafepoint,
            ref args,
            host_wait: None,
        } if helper == FRONTEND_RUNTIME_HELPER_REFLECT_HAS
            && args == &vec![ValueId::new(1), ValueId::new(2)]
    ));
}

#[test]
fn frontend_module_property_stores_use_strict_runtime_helper() {
    let (source, parsed, _, checked) = parsed_checked_typescript_module(
        "function mutate(box: any, key: any, value: number) {\n\
           box[key] = value;\n\
           return box[key];\n\
         }\n",
    );
    let lowered = lower_frontend_function_to_hir(&source, &parsed, &checked, "mutate", &[])
        .expect("module property writes should lower through the strict runtime helper");

    assert!(
        lowered.hir.blocks[0]
            .operations
            .iter()
            .any(|operation| matches!(
                operation.kind,
                HirOperationKind::Call {
                    target: CallTarget::RuntimeHelper(helper),
                    abi: CallAbi::RuntimeSafepoint,
                    ref args,
                    host_wait: None,
                } if helper == FRONTEND_RUNTIME_HELPER_STORE_NAMED_PROPERTY_STRICT
                    && args == &vec![ValueId::new(1), ValueId::new(2), ValueId::new(3)]
            ))
    );
    assert!(
        !lowered.hir.blocks[0]
            .operations
            .iter()
            .any(|operation| matches!(
                operation.kind,
                HirOperationKind::Call {
                    target: CallTarget::RuntimeHelper(helper),
                    ..
                } if helper == FRONTEND_RUNTIME_HELPER_STORE_NAMED_PROPERTY
            ))
    );
}

#[test]
fn frontend_use_strict_function_property_stores_use_strict_runtime_helper() {
    let (source, parsed, _, checked) = parsed_checked_typescript_script(
        "function mutate(box: any, key: any, value: number) {\n\
           \"use strict\";\n\
           box[key] = value;\n\
           return box[key];\n\
         }\n",
    );
    let lowered = lower_frontend_function_to_hir(&source, &parsed, &checked, "mutate", &[])
        .expect("\"use strict\" function writes should lower through the strict runtime helper");

    assert!(
        lowered.hir.blocks[0]
            .operations
            .iter()
            .any(|operation| matches!(
                operation.kind,
                HirOperationKind::Call {
                    target: CallTarget::RuntimeHelper(helper),
                    abi: CallAbi::RuntimeSafepoint,
                    ref args,
                    host_wait: None,
                } if helper == FRONTEND_RUNTIME_HELPER_STORE_NAMED_PROPERTY_STRICT
                    && args == &vec![ValueId::new(1), ValueId::new(2), ValueId::new(3)]
            ))
    );
    assert!(
        !lowered.hir.blocks[0]
            .operations
            .iter()
            .any(|operation| matches!(
                operation.kind,
                HirOperationKind::Call {
                    target: CallTarget::RuntimeHelper(helper),
                    ..
                } if helper == FRONTEND_RUNTIME_HELPER_STORE_NAMED_PROPERTY
            ))
    );
}

#[test]
fn frontend_module_delete_uses_strict_runtime_helper() {
    let (source, parsed, _, checked) = parsed_checked_typescript_module(
        "function mutate(box: any, key: any) {\n\
           delete box[key];\n\
           return box[key];\n\
         }\n",
    );
    let lowered = lower_frontend_function_to_hir(&source, &parsed, &checked, "mutate", &[])
        .expect("module delete should lower through the strict runtime helper");

    assert!(
        lowered.hir.blocks[0]
            .operations
            .iter()
            .any(|operation| matches!(
                operation.kind,
                HirOperationKind::Call {
                    target: CallTarget::RuntimeHelper(helper),
                    abi: CallAbi::RuntimeSafepoint,
                    ref args,
                    host_wait: None,
                } if helper == FRONTEND_RUNTIME_HELPER_DELETE_NAMED_PROPERTY_STRICT
                    && args == &vec![ValueId::new(1), ValueId::new(2)]
            ))
    );
    assert!(
        !lowered.hir.blocks[0]
            .operations
            .iter()
            .any(|operation| matches!(
                operation.kind,
                HirOperationKind::Call {
                    target: CallTarget::RuntimeHelper(helper),
                    ..
                } if helper == FRONTEND_RUNTIME_HELPER_DELETE_NAMED_PROPERTY
            ))
    );
}

#[test]
fn frontend_use_strict_function_delete_uses_strict_runtime_helper() {
    let (source, parsed, _, checked) = parsed_checked_typescript_script(
        "function mutate(box: any, key: any) {\n\
           \"use strict\";\n\
           delete box[key];\n\
           return box[key];\n\
         }\n",
    );
    let lowered = lower_frontend_function_to_hir(&source, &parsed, &checked, "mutate", &[])
        .expect("\"use strict\" delete should lower through the strict runtime helper");

    assert!(
        lowered.hir.blocks[0]
            .operations
            .iter()
            .any(|operation| matches!(
                operation.kind,
                HirOperationKind::Call {
                    target: CallTarget::RuntimeHelper(helper),
                    abi: CallAbi::RuntimeSafepoint,
                    ref args,
                    host_wait: None,
                } if helper == FRONTEND_RUNTIME_HELPER_DELETE_NAMED_PROPERTY_STRICT
                    && args == &vec![ValueId::new(1), ValueId::new(2)]
            ))
    );
    assert!(
        !lowered.hir.blocks[0]
            .operations
            .iter()
            .any(|operation| matches!(
                operation.kind,
                HirOperationKind::Call {
                    target: CallTarget::RuntimeHelper(helper),
                    ..
                } if helper == FRONTEND_RUNTIME_HELPER_DELETE_NAMED_PROPERTY
            ))
    );
}

#[test]
fn frontend_property_lowering_mixes_guarded_loads_with_delete_boundary_helpers() {
    let (source, parsed, bound, checked) = parsed_checked_typescript_script(
        "class Box {\n\
           value: number;\n\
         }\n\
         function read(flag: number, safeBox: Box, mutatedBox: Box) {\n\
           if (flag) {\n\
             return safeBox.value;\n\
           }\n\
           delete mutatedBox.value;\n\
           return mutatedBox.value;\n\
         }\n",
    );
    let box_symbol = bound
        .resolve_symbol(bound.root_scope, "Box")
        .expect("class symbol should bind");
    let lowered = lower_frontend_function_to_hir(
        &source,
        &parsed,
        &checked,
        "read",
        &[FrontendMemberSlotBinding::property(
            box_symbol,
            "value",
            ReceiverPropertyProofKind::ClassDataProperty,
            ReceiverMethodSlotGuard::new(101, ReceiverMethodSlotGuardKind::ClassDataPropertySlot)
                .with_descriptor_version(17, 3),
        )],
    )
    .expect("mixed guarded-property and delete-boundary function should lower");

    assert!(lowered.call_sites.is_empty(), "{:#?}", lowered.call_sites);
    assert!(lowered.hir.blocks.iter().any(|block| {
        block.operations.iter().any(|operation| {
            matches!(
                operation.kind,
                HirOperationKind::LoadLocation {
                    base,
                    location: MemoryLocation::DescriptorVersionToken(token),
                } if base == ValueId::new(2) && token == VersionTokenId::new(17)
            )
        })
    }));
    assert!(lowered.hir.blocks.iter().any(|block| {
        block.operations.iter().any(|operation| {
            matches!(
                operation.kind,
                HirOperationKind::BinaryI32 {
                    op: I32BinaryOp::Eq,
                    ..
                }
            )
        })
    }));
    assert!(lowered.hir.blocks.iter().any(|block| {
        block.operations.iter().any(|operation| {
            matches!(
                operation.kind,
                HirOperationKind::LoadLocation {
                    base,
                    location: MemoryLocation::Field(field_id),
                } if base == ValueId::new(2) && field_id == FieldId::new(101)
            )
        })
    }));
    assert!(lowered.hir.blocks.iter().any(|block| {
        block.operations.iter().any(|operation| {
            matches!(
                operation.kind,
                HirOperationKind::Call {
                    target: CallTarget::RuntimeHelper(helper),
                    abi: CallAbi::RuntimeSafepoint,
                    ref args,
                    host_wait: None,
                } if helper == FRONTEND_RUNTIME_HELPER_DELETE_NAMED_PROPERTY
                    && args.len() == 2
                    && args[0] == ValueId::new(3)
            )
        })
    }));
    assert!(lowered.hir.blocks.iter().any(|block| {
        block.operations.iter().any(|operation| {
            matches!(
                operation.kind,
                HirOperationKind::Call {
                    target: CallTarget::RuntimeHelper(helper),
                    abi: CallAbi::RuntimeSafepoint,
                    ref args,
                    host_wait: None,
                } if helper == FRONTEND_RUNTIME_HELPER_LOAD_NAMED_PROPERTY
                    && args.len() == 2
                    && args[0] == ValueId::new(3)
            )
        })
    }));
    assert_eq!(
        source
            .text_for_span(checked.member_slot_evidence[0].span)
            .expect("member-slot evidence span should resolve")
            .trim(),
        "safeBox.value"
    );
}

#[test]
fn frontend_property_lowering_requires_descriptor_version_tokens_after_delete_boundary() {
    let (_source, parsed, bound, checked) = parsed_checked_typescript_script(
        "class Box {\n\
           value: number;\n\
         }\n\
         function read(box: Box) {\n\
           delete box.value;\n\
           return box.value;\n\
         }\n",
    );
    let box_symbol = bound
        .resolve_symbol(bound.root_scope, "Box")
        .expect("class symbol should bind");
    let error = lower_frontend_function_to_hir(
        &_source,
        &parsed,
        &checked,
        "read",
        &[FrontendMemberSlotBinding::property(
            box_symbol,
            "value",
            ReceiverPropertyProofKind::ClassDataProperty,
            ReceiverMethodSlotGuard::new(101, ReceiverMethodSlotGuardKind::ClassDataPropertySlot),
        )],
    )
    .expect_err("descriptor-mutated property load should fail closed without version tokens");

    match error {
        FrontendLoweringError::MissingMemberSlotBinding {
            receiver_type,
            member_name,
            guard_requirement,
            ..
        } => {
            assert_eq!(receiver_type, box_symbol);
            assert_eq!(member_name, "value");
            assert_eq!(
                guard_requirement,
                ReceiverSlotGuardRequirement::descriptor_version()
            );
        }
        other => panic!("unexpected lowering error: {other:?}"),
    }
}

#[test]
fn frontend_destructured_property_lowering_requires_descriptor_version_tokens_after_boundary() {
    let (_source, parsed, bound, checked) = parsed_checked_typescript_script(
        "class Box {\n\
           value: number;\n\
         }\n\
         function read(box: Box) {\n\
           delete box.value;\n\
           const { value } = box;\n\
           return value;\n\
         }\n",
    );
    let box_symbol = bound
        .resolve_symbol(bound.root_scope, "Box")
        .expect("class symbol should bind");
    let error = lower_frontend_function_to_hir(
        &_source,
        &parsed,
        &checked,
        "read",
        &[FrontendMemberSlotBinding::property(
            box_symbol,
            "value",
            ReceiverPropertyProofKind::ClassDataProperty,
            ReceiverMethodSlotGuard::new(205, ReceiverMethodSlotGuardKind::ClassDataPropertySlot),
        )],
    )
    .expect_err("destructured property binding should fail closed without version tokens");

    match error {
        FrontendLoweringError::MissingMemberSlotBinding {
            receiver_type,
            member_name,
            guard_requirement,
            ..
        } => {
            assert_eq!(receiver_type, box_symbol);
            assert_eq!(member_name, "value");
            assert_eq!(
                guard_requirement,
                ReceiverSlotGuardRequirement::descriptor_version()
            );
        }
        other => panic!("unexpected lowering error: {other:?}"),
    }
}

#[test]
fn frontend_destructured_property_lowering_uses_versioned_slot_guard_fallback_after_boundary() {
    let (_source, parsed, bound, checked) = parsed_checked_typescript_script(
        "class Box {\n\
           value: number;\n\
         }\n\
         function read(box: Box, key: any, descriptor: any) {\n\
           Reflect.defineProperty(box, key, descriptor);\n\
           const { value } = box;\n\
           return value;\n\
         }\n",
    );
    let box_symbol = bound
        .resolve_symbol(bound.root_scope, "Box")
        .expect("class symbol should bind");
    let lowered = lower_frontend_function_to_hir(
        &_source,
        &parsed,
        &checked,
        "read",
        &[FrontendMemberSlotBinding::property(
            box_symbol,
            "value",
            ReceiverPropertyProofKind::ClassDataProperty,
            ReceiverMethodSlotGuard::new(207, ReceiverMethodSlotGuardKind::ClassDataPropertySlot)
                .with_descriptor_version(29, 6),
        )],
    )
    .expect("destructured property binding should lower through guarded fast and slow paths");

    assert!(lowered.call_sites.is_empty(), "{:#?}", lowered.call_sites);
    assert!(lowered.hir.blocks.iter().any(|block| {
        block.operations.iter().any(|operation| {
            matches!(
                operation.kind,
                HirOperationKind::LoadLocation {
                    base,
                    location: MemoryLocation::DescriptorVersionToken(token),
                } if base == ValueId::new(1) && token == VersionTokenId::new(29)
            )
        })
    }));
    assert!(lowered.hir.blocks.iter().any(|block| {
        block.operations.iter().any(|operation| {
            matches!(
                operation.kind,
                HirOperationKind::LoadLocation {
                    base,
                    location: MemoryLocation::Field(field_id),
                } if base == ValueId::new(1) && field_id == FieldId::new(207)
            )
        })
    }));
    assert!(lowered.hir.blocks.iter().any(|block| {
        block.operations.iter().any(|operation| {
            matches!(
                operation.kind,
                HirOperationKind::Call {
                    target: CallTarget::RuntimeHelper(helper),
                    abi: CallAbi::RuntimeSafepoint,
                    ref args,
                    host_wait: None,
                } if helper == FRONTEND_RUNTIME_HELPER_LOAD_NAMED_PROPERTY
                    && args.len() == 2
                    && args[0] == ValueId::new(1)
            )
        })
    }));
}

#[test]
fn frontend_destructuring_assignment_property_lowering_uses_versioned_slot_guard_fallback_after_boundary()
 {
    let (_source, parsed, bound, checked) = parsed_checked_typescript_script(
        "class Box {\n\
           value: number;\n\
         }\n\
         function read(box: Box, key: any, descriptor: any) {\n\
           let current = 0;\n\
           Reflect.defineProperty(box, key, descriptor);\n\
           ({ value: current } = box);\n\
           return current;\n\
         }\n",
    );
    let box_symbol = bound
        .resolve_symbol(bound.root_scope, "Box")
        .expect("class symbol should bind");
    let lowered = lower_frontend_function_to_hir(
        &_source,
        &parsed,
        &checked,
        "read",
        &[FrontendMemberSlotBinding::property(
            box_symbol,
            "value",
            ReceiverPropertyProofKind::ClassDataProperty,
            ReceiverMethodSlotGuard::new(313, ReceiverMethodSlotGuardKind::ClassDataPropertySlot)
                .with_descriptor_version(31, 7),
        )],
    )
    .expect("destructuring assignment property should lower through guarded fast and slow paths");

    assert!(lowered.call_sites.is_empty(), "{:#?}", lowered.call_sites);
    assert!(lowered.hir.blocks.iter().any(|block| {
        block.operations.iter().any(|operation| {
            matches!(
                operation.kind,
                HirOperationKind::LoadLocation {
                    base,
                    location: MemoryLocation::DescriptorVersionToken(token),
                } if base == ValueId::new(1) && token == VersionTokenId::new(31)
            )
        })
    }));
    assert!(lowered.hir.blocks.iter().any(|block| {
        block.operations.iter().any(|operation| {
            matches!(
                operation.kind,
                HirOperationKind::LoadLocation {
                    base,
                    location: MemoryLocation::Field(field_id),
                } if base == ValueId::new(1) && field_id == FieldId::new(313)
            )
        })
    }));
    assert!(lowered.hir.blocks.iter().any(|block| {
        block.operations.iter().any(|operation| {
            matches!(
                operation.kind,
                HirOperationKind::Call {
                    target: CallTarget::RuntimeHelper(helper),
                    abi: CallAbi::RuntimeSafepoint,
                    ref args,
                    host_wait: None,
                } if helper == FRONTEND_RUNTIME_HELPER_LOAD_NAMED_PROPERTY
                    && args.len() == 2
                    && args[0] == ValueId::new(1)
            )
        })
    }));
}

#[test]
fn frontend_property_store_lowering_uses_versioned_slot_guard_fallback_after_descriptor_boundary() {
    let (_source, parsed, bound, checked) = parsed_checked_typescript_script(
        "class Box {\n\
           value: number;\n\
         }\n\
         function write(box: Box, key: any, descriptor: any, next: number) {\n\
           Reflect.defineProperty(box, key, descriptor);\n\
           box.value = next;\n\
           return next;\n\
         }\n",
    );
    let box_symbol = bound
        .resolve_symbol(bound.root_scope, "Box")
        .expect("class symbol should bind");
    let lowered = lower_frontend_function_to_hir(
        &_source,
        &parsed,
        &checked,
        "write",
        &[FrontendMemberSlotBinding::property(
            box_symbol,
            "value",
            ReceiverPropertyProofKind::ClassDataProperty,
            ReceiverMethodSlotGuard::new(133, ReceiverMethodSlotGuardKind::ClassDataPropertySlot)
                .with_descriptor_version(21, 4),
        )],
    )
    .expect("descriptor-mutated property store should lower through guarded fast and slow paths");

    assert!(lowered.call_sites.is_empty(), "{:#?}", lowered.call_sites);
    assert!(lowered.hir.blocks.iter().any(|block| {
        block.operations.iter().any(|operation| {
            matches!(
                operation.kind,
                HirOperationKind::LoadLocation {
                    base,
                    location: MemoryLocation::DescriptorVersionToken(token),
                } if base == ValueId::new(1) && token == VersionTokenId::new(21)
            )
        })
    }));
    assert!(lowered.hir.blocks.iter().any(|block| {
        block.operations.iter().any(|operation| {
            matches!(
                operation.kind,
                HirOperationKind::BinaryI32 {
                    op: I32BinaryOp::Eq,
                    ..
                }
            )
        })
    }));
    assert!(lowered.hir.blocks.iter().any(|block| {
        block.operations.iter().any(|operation| {
            matches!(
                operation.kind,
                HirOperationKind::StoreLocation {
                    base,
                    location: MemoryLocation::Field(field_id),
                    value,
                    edge_kind: HeapEdgeKind::TaggedValue,
                } if field_id == FieldId::new(133) && base == ValueId::new(1) && value == ValueId::new(4)
            )
        })
    }));
    assert!(lowered.hir.blocks.iter().any(|block| {
        block.operations.iter().any(|operation| {
            matches!(
                operation.kind,
                HirOperationKind::Call {
                    target: CallTarget::RuntimeHelper(helper),
                    abi: CallAbi::RuntimeSafepoint,
                    ref args,
                    host_wait: None,
                } if helper == FRONTEND_RUNTIME_HELPER_STORE_NAMED_PROPERTY
                    && args.len() == 3
                    && args[0] == ValueId::new(1)
                    && args[2] == ValueId::new(4)
            )
        })
    }));

    let mir =
        lower_hir_to_mir(&lowered.hir).expect("versioned descriptor guard HIR should lower to MIR");
    assert!(mir.blocks.iter().any(|block| {
        block.instructions.iter().any(|instruction| {
            matches!(
                instruction.kind,
                MirInstructionKind::LoadLocation {
                    base,
                    location: MemoryLocation::DescriptorVersionToken(token),
                } if base == ValueId::new(1) && token == VersionTokenId::new(21)
            )
        })
    }));
    assert!(mir.blocks.iter().any(|block| {
        block.instructions.iter().any(|instruction| {
            matches!(
                instruction.kind,
                MirInstructionKind::BinaryI32 {
                    op: I32BinaryOp::Eq,
                    ..
                }
            )
        })
    }));

    let optimized =
        optimize_mir(&mir).expect("versioned descriptor guard MIR should optimize before LIR");
    let lir = lower_mir_to_lir(&optimized.function)
        .expect("versioned descriptor guard MIR should lower to LIR");
    assert!(lir.blocks.iter().any(|block| {
        block.instructions.iter().any(|instruction| {
            matches!(
                instruction,
                LirInstruction::LoadLocation {
                    base,
                    location: MemoryLocation::DescriptorVersionToken(token),
                    ..
                } if *base == ValueId::new(1) && *token == VersionTokenId::new(21)
            )
        })
    }));
    assert!(lir.blocks.iter().any(|block| {
        block.instructions.iter().any(|instruction| {
            matches!(
                instruction,
                LirInstruction::BinaryI32 {
                    op: I32BinaryOp::Eq,
                    ..
                }
            )
        })
    }));
}

#[test]
fn frontend_property_nullish_assignment_uses_versioned_slot_guard_fallback_after_delete_boundary() {
    let (_source, parsed, bound, checked) = parsed_checked_typescript_script(
        "class Box {\n\
           value: number;\n\
         }\n\
         function fill(box: Box, next: number) {\n\
           delete box.value;\n\
           box.value ??= next;\n\
           return box.value;\n\
         }\n",
    );
    let box_symbol = bound
        .resolve_symbol(bound.root_scope, "Box")
        .expect("class symbol should bind");
    let lowered = lower_frontend_function_to_hir(
        &_source,
        &parsed,
        &checked,
        "fill",
        &[FrontendMemberSlotBinding::property(
            box_symbol,
            "value",
            ReceiverPropertyProofKind::ClassDataProperty,
            ReceiverMethodSlotGuard::new(197, ReceiverMethodSlotGuardKind::ClassDataPropertySlot)
                .with_descriptor_version(27, 5),
        )],
    )
    .expect(
        "descriptor-mutated nullish assignment should lower through guarded fast and slow paths",
    );

    assert!(lowered.hir.blocks.iter().any(|block| {
        block.operations.iter().any(|operation| {
            matches!(
                operation.kind,
                HirOperationKind::Call {
                    target: CallTarget::RuntimeHelper(helper),
                    abi: CallAbi::RuntimeSafepoint,
                    ref args,
                    host_wait: None,
                } if helper == FRONTEND_RUNTIME_HELPER_DELETE_NAMED_PROPERTY
                    && args.len() == 2
                    && args[0] == ValueId::new(1)
            )
        })
    }));
    assert!(lowered.hir.blocks.iter().any(|block| {
        block.operations.iter().any(|operation| {
            matches!(
                operation.kind,
                HirOperationKind::LoadLocation {
                    base,
                    location: MemoryLocation::DescriptorVersionToken(token),
                } if base == ValueId::new(1) && token == VersionTokenId::new(27)
            )
        })
    }));
    assert!(lowered.hir.blocks.iter().any(|block| {
        block.operations.iter().any(|operation| {
            matches!(
                operation.kind,
                HirOperationKind::Call {
                    target: CallTarget::RuntimeHelper(helper),
                    abi: CallAbi::RuntimeNoSafepoint,
                    ref args,
                    host_wait: None,
                } if helper == FRONTEND_RUNTIME_HELPER_IS_NULLISH && args.len() == 1
            )
        })
    }));
    assert!(lowered.hir.blocks.iter().any(|block| {
        block.operations.iter().any(|operation| {
            matches!(
                operation.kind,
                HirOperationKind::StoreLocation {
                    base,
                    location: MemoryLocation::Field(field_id),
                    value,
                    edge_kind: HeapEdgeKind::TaggedValue,
                } if base == ValueId::new(1)
                    && field_id == FieldId::new(197)
                    && value == ValueId::new(2)
            )
        })
    }));
    assert!(lowered.hir.blocks.iter().any(|block| {
        block.operations.iter().any(|operation| {
            matches!(
                operation.kind,
                HirOperationKind::Call {
                    target: CallTarget::RuntimeHelper(helper),
                    abi: CallAbi::RuntimeSafepoint,
                    ref args,
                    host_wait: None,
                } if helper == FRONTEND_RUNTIME_HELPER_STORE_NAMED_PROPERTY
                    && args.len() == 3
                    && args[0] == ValueId::new(1)
                    && args[2] == ValueId::new(2)
            )
        })
    }));
    assert!(lowered.hir.blocks.iter().any(|block| {
        block.operations.iter().any(|operation| {
            matches!(
                operation.kind,
                HirOperationKind::Call {
                    target: CallTarget::RuntimeHelper(helper),
                    abi: CallAbi::RuntimeSafepoint,
                    ref args,
                    host_wait: None,
                } if helper == FRONTEND_RUNTIME_HELPER_LOAD_NAMED_PROPERTY
                    && args.len() == 2
                    && args[0] == ValueId::new(1)
            )
        })
    }));
}

#[test]
fn frontend_member_call_lowering_uses_versioned_slot_guard_fallback_after_prototype_boundary() {
    let (_source, parsed, bound, checked) = parsed_checked_typescript_script(
        "class Service {\n\
           ping(payload: number): number { return payload; }\n\
         }\n\
         function invoke(service: Service, proto: any, payload: number) {\n\
           Reflect.setPrototypeOf(service, proto);\n\
           return service.ping(payload);\n\
         }\n",
    );
    let service_symbol = bound
        .resolve_symbol(bound.root_scope, "Service")
        .expect("class symbol should bind");
    let lowered = lower_frontend_function_to_hir(
        &_source,
        &parsed,
        &checked,
        "invoke",
        &[FrontendMemberSlotBinding::new(
            service_symbol,
            "ping",
            ts4::frontend::ReceiverMethodProofKind::ClassMethod,
            ReceiverMethodSlotGuard::new(141, ReceiverMethodSlotGuardKind::ClassMethodSlot)
                .with_prototype_version(23, 5),
        )],
    )
    .expect("prototype-mutated member call should lower through guarded fast and slow paths");

    assert_eq!(lowered.call_sites.len(), 1);
    assert!(lowered.hir.blocks.iter().any(|block| {
        block.operations.iter().any(|operation| {
            matches!(
                operation.kind,
                HirOperationKind::LoadLocation {
                    base,
                    location: MemoryLocation::PrototypeVersionToken(token),
                } if base == ValueId::new(1) && token == VersionTokenId::new(23)
            )
        })
    }));
    assert!(lowered.hir.blocks.iter().any(|block| {
        block.operations.iter().any(|operation| {
            matches!(
                operation.kind,
                HirOperationKind::BinaryI32 {
                    op: I32BinaryOp::Eq,
                    ..
                }
            )
        })
    }));
    assert!(lowered.hir.blocks.iter().any(|block| {
        block.operations.iter().any(|operation| {
            matches!(
                operation.kind,
                HirOperationKind::Call {
                    target: CallTarget::RuntimeHelper(helper),
                    abi: CallAbi::RuntimeSafepoint,
                    ref args,
                    host_wait: None,
                } if helper == FRONTEND_RUNTIME_HELPER_REFLECT_SET_PROTOTYPE
                    && args == &vec![ValueId::new(1), ValueId::new(2)]
            )
        })
    }));
    assert!(lowered.hir.blocks.iter().any(|block| {
        block.operations.iter().any(|operation| {
            matches!(
                operation.kind,
                HirOperationKind::LoadLocation {
                    base,
                    location: MemoryLocation::Field(field_id),
                } if field_id == FieldId::new(141) && base == ValueId::new(1)
            )
        })
    }));
    assert!(lowered.hir.blocks.iter().any(|block| {
        block.operations.iter().any(|operation| {
            matches!(
                operation.kind,
                HirOperationKind::Call {
                    target: CallTarget::RuntimeHelper(helper),
                    abi: CallAbi::RuntimeSafepoint,
                    ref args,
                    host_wait: None,
                } if helper == FRONTEND_RUNTIME_HELPER_LOAD_NAMED_PROPERTY
                    && args.len() == 2
                    && args[0] == ValueId::new(1)
            )
        })
    }));

    let mir =
        lower_hir_to_mir(&lowered.hir).expect("versioned prototype guard HIR should lower to MIR");
    assert!(mir.blocks.iter().any(|block| {
        block.instructions.iter().any(|instruction| {
            matches!(
                instruction.kind,
                MirInstructionKind::LoadLocation {
                    base,
                    location: MemoryLocation::PrototypeVersionToken(token),
                } if base == ValueId::new(1) && token == VersionTokenId::new(23)
            )
        })
    }));
    assert!(mir.blocks.iter().any(|block| {
        block.instructions.iter().any(|instruction| {
            matches!(
                instruction.kind,
                MirInstructionKind::BinaryI32 {
                    op: I32BinaryOp::Eq,
                    ..
                }
            )
        })
    }));
}

#[test]
fn frontend_member_call_lowering_mixes_guarded_calls_with_prototype_boundary_helpers() {
    let (source, parsed, bound, checked) = parsed_checked_typescript_script(
        "class Service {\n\
           ping(value: number): number { return value; }\n\
         }\n\
         function invoke(flag: number, safeService: Service, mutatedService: Service, proto: any, payload: number) {\n\
           if (flag) {\n\
             return safeService.ping(payload);\n\
           }\n\
           Reflect.setPrototypeOf(mutatedService, proto);\n\
           return payload;\n\
         }\n",
    );
    let service_symbol = bound
        .resolve_symbol(bound.root_scope, "Service")
        .expect("class symbol should bind");
    let lowered = lower_frontend_function_to_hir(
        &source,
        &parsed,
        &checked,
        "invoke",
        &[FrontendMemberSlotBinding::new(
            service_symbol,
            "ping",
            ts4::frontend::ReceiverMethodProofKind::ClassMethod,
            ReceiverMethodSlotGuard::new(97, ReceiverMethodSlotGuardKind::ClassMethodSlot),
        )],
    )
    .expect("mixed guarded-call and prototype-boundary function should lower");

    assert_eq!(lowered.call_sites.len(), 1);
    assert_eq!(
        source
            .text_for_span(lowered.call_sites[0].span())
            .expect("call-site span should resolve")
            .trim(),
        "safeService.ping"
    );
    assert!(lowered.hir.blocks.iter().any(|block| {
        block.operations.iter().any(|operation| {
            matches!(
                operation.kind,
                HirOperationKind::LoadLocation {
                    base,
                    location: MemoryLocation::Field(field_id),
                } if base == ValueId::new(2) && field_id == FieldId::new(97)
            )
        })
    }));
    assert!(lowered.hir.blocks.iter().any(|block| {
        block.operations.iter().any(|operation| {
            matches!(
                operation.kind,
                HirOperationKind::Call {
                    target: CallTarget::RuntimeHelper(helper),
                    abi: CallAbi::RuntimeSafepoint,
                    ref args,
                    host_wait: None,
                } if helper == FRONTEND_RUNTIME_HELPER_REFLECT_SET_PROTOTYPE
                    && args == &vec![ValueId::new(3), ValueId::new(4)]
            )
        })
    }));
    assert!(matches!(
        lowered.hir.blocks[0].terminator.kind,
        HirTerminatorKind::Branch {
            condition,
            then_target,
            else_target,
        } if condition == ValueId::new(1)
            && then_target == BlockId::new(1)
            && else_target == BlockId::new(2)
    ));
}

#[test]
fn frontend_member_call_lowering_mixes_guarded_calls_with_proto_assignment_helpers() {
    let (source, parsed, bound, checked) = parsed_checked_typescript_script(
        "class Service {\n\
           ping(value: number): number { return value; }\n\
         }\n\
         function invoke(flag: number, safeService: Service, mutatedService: Service, proto: any, payload: number) {\n\
           if (flag) {\n\
             return safeService.ping(payload);\n\
           }\n\
           mutatedService.__proto__ = proto;\n\
           return payload;\n\
         }\n",
    );
    let service_symbol = bound
        .resolve_symbol(bound.root_scope, "Service")
        .expect("class symbol should bind");
    let lowered = lower_frontend_function_to_hir(
        &source,
        &parsed,
        &checked,
        "invoke",
        &[FrontendMemberSlotBinding::new(
            service_symbol,
            "ping",
            ts4::frontend::ReceiverMethodProofKind::ClassMethod,
            ReceiverMethodSlotGuard::new(111, ReceiverMethodSlotGuardKind::ClassMethodSlot),
        )],
    )
    .expect("mixed guarded-call and __proto__ assignment function should lower");

    assert_eq!(lowered.call_sites.len(), 1);
    assert_eq!(
        source
            .text_for_span(lowered.call_sites[0].span())
            .expect("call-site span should resolve")
            .trim(),
        "safeService.ping"
    );
    assert!(lowered.hir.blocks.iter().any(|block| {
        block.operations.iter().any(|operation| {
            matches!(
                operation.kind,
                HirOperationKind::Call {
                    target: CallTarget::RuntimeHelper(helper),
                    abi: CallAbi::RuntimeSafepoint,
                    ref args,
                    host_wait: None,
                } if helper == FRONTEND_RUNTIME_HELPER_STORE_NAMED_PROPERTY
                    && args.len() == 3
                    && args[0] == ValueId::new(3)
                    && args[2] == ValueId::new(4)
            )
        })
    }));
}

#[test]
fn frontend_member_call_lowering_mixes_guarded_calls_with_prototype_member_write_helpers() {
    let (source, parsed, bound, checked) = parsed_checked_typescript_script(
        "class Service {\n\
           ping(value: number): number { return value; }\n\
         }\n\
         function invoke(flag: number, safeService: Service, holder: any, replacement: any, payload: number) {\n\
           if (flag) {\n\
             return safeService.ping(payload);\n\
           }\n\
           holder.prototype.ping = replacement;\n\
           return payload;\n\
         }\n",
    );
    let service_symbol = bound
        .resolve_symbol(bound.root_scope, "Service")
        .expect("class symbol should bind");
    let lowered = lower_frontend_function_to_hir(
        &source,
        &parsed,
        &checked,
        "invoke",
        &[FrontendMemberSlotBinding::new(
            service_symbol,
            "ping",
            ts4::frontend::ReceiverMethodProofKind::ClassMethod,
            ReceiverMethodSlotGuard::new(121, ReceiverMethodSlotGuardKind::ClassMethodSlot),
        )],
    )
    .expect("mixed guarded-call and prototype-member write function should lower");

    assert_eq!(lowered.call_sites.len(), 1);
    assert_eq!(
        source
            .text_for_span(lowered.call_sites[0].span())
            .expect("call-site span should resolve")
            .trim(),
        "safeService.ping"
    );
    assert!(lowered.hir.blocks.iter().any(|block| {
        block.operations.iter().any(|operation| {
            matches!(
                operation.kind,
                HirOperationKind::Call {
                    target: CallTarget::RuntimeHelper(helper),
                    abi: CallAbi::RuntimeSafepoint,
                    ref args,
                    host_wait: None,
                } if helper == FRONTEND_RUNTIME_HELPER_LOAD_NAMED_PROPERTY
                    && args.len() == 2
                    && args[0] == ValueId::new(3)
            )
        })
    }));
    assert!(lowered.hir.blocks.iter().any(|block| {
        block.operations.iter().any(|operation| {
            matches!(
                operation.kind,
                HirOperationKind::Call {
                    target: CallTarget::RuntimeHelper(helper),
                    abi: CallAbi::RuntimeSafepoint,
                    ref args,
                    host_wait: None,
                } if helper == FRONTEND_RUNTIME_HELPER_STORE_NAMED_PROPERTY
                    && args.len() == 3
                    && args[2] == ValueId::new(4)
            )
        })
    }));
}

#[test]
fn frontend_numeric_literals_and_binary_expressions_lower_into_hir() {
    let (source, parsed, _, checked) = parsed_checked_typescript_script(
        "function compute(lhs: number, rhs: number) {\n\
           const bonus = 2;\n\
           return lhs + rhs + bonus;\n\
         }\n",
    );
    let lowered = lower_frontend_function_to_hir(&source, &parsed, &checked, "compute", &[])
        .expect("frontend function with literals and binary ops should lower");

    assert!(matches!(
        lowered.hir.blocks[0].operations[2].kind,
        HirOperationKind::ConstantI32(2)
    ));
    assert!(matches!(
        lowered.hir.blocks[0].operations[3].kind,
        HirOperationKind::BinaryI32 {
            op: I32BinaryOp::Add,
            lhs,
            rhs,
        } if lhs == ValueId::new(1) && rhs == ValueId::new(2)
    ));
    assert!(matches!(
        lowered.hir.blocks[0].operations[4].kind,
        HirOperationKind::BinaryI32 {
            op: I32BinaryOp::Add,
            lhs,
            rhs,
        } if lhs == ValueId::new(4) && rhs == ValueId::new(3)
    ));
    assert!(matches!(
        lowered.hir.blocks[0].terminator.kind,
        HirTerminatorKind::Return {
            value: Some(value)
        } if value == ValueId::new(5)
    ));
}

#[test]
fn frontend_branching_member_call_lowering_builds_real_hir_cfg() {
    let (source, parsed, bound, checked) = parsed_checked_typescript_script(
        "class Service {\n\
           ping(value: number): number { return value; }\n\
         }\n\
         function invoke(service: Service, payload: number) {\n\
           if (payload) {\n\
             return service.ping(payload);\n\
           }\n\
           return payload;\n\
         }\n",
    );
    let service_symbol = bound
        .resolve_symbol(bound.root_scope, "Service")
        .expect("class symbol should bind");
    let lowered = lower_frontend_function_to_hir(
        &source,
        &parsed,
        &checked,
        "invoke",
        &[FrontendMemberSlotBinding::new(
            service_symbol,
            "ping",
            ts4::frontend::ReceiverMethodProofKind::ClassMethod,
            ReceiverMethodSlotGuard::new(41, ReceiverMethodSlotGuardKind::ClassMethodSlot),
        )],
    )
    .expect("branching frontend function should lower");

    assert_eq!(lowered.hir.blocks.len(), 3);
    assert_eq!(lowered.call_sites.len(), 1);
    assert_eq!(
        source
            .text_for_span(lowered.call_sites[0].span())
            .expect("call-site span should resolve")
            .trim(),
        "service.ping"
    );
    assert!(matches!(
        lowered.hir.blocks[0].terminator.kind,
        HirTerminatorKind::Branch {
            condition,
            then_target,
            else_target,
        } if condition == ValueId::new(2)
            && then_target == BlockId::new(1)
            && else_target == BlockId::new(2)
    ));
    assert!(matches!(
        lowered.hir.blocks[1].operations[0].kind,
        HirOperationKind::LoadLocation {
            location: MemoryLocation::Field(field_id),
            ..
        } if field_id == FieldId::new(41)
    ));
    assert!(matches!(
        lowered.hir.blocks[1].operations[1].kind,
        HirOperationKind::Call {
            target: CallTarget::Indirect(_),
            abi: CallAbi::Managed,
            ..
        }
    ));
    assert!(matches!(
        lowered.hir.blocks[1].terminator.kind,
        HirTerminatorKind::Return { value: Some(_) }
    ));
    assert!(matches!(
        lowered.hir.blocks[2].terminator.kind,
        HirTerminatorKind::Return {
            value: Some(value)
        } if value == ValueId::new(2)
    ));
}

#[test]
fn frontend_branching_member_call_lowering_devirtualizes_nested_block_calls() {
    let (source, parsed, bound, checked) = parsed_checked_typescript_script(
        "class Service {\n\
           ping(value: number): number { return value; }\n\
         }\n\
         function invoke(service: Service, payload: number) {\n\
           if (payload) {\n\
             {\n\
               return service.ping(payload);\n\
             }\n\
           }\n\
           return payload;\n\
         }\n",
    );
    let service_symbol = bound
        .resolve_symbol(bound.root_scope, "Service")
        .expect("class symbol should bind");
    let lowered = lower_frontend_function_to_hir(
        &source,
        &parsed,
        &checked,
        "invoke",
        &[FrontendMemberSlotBinding::new(
            service_symbol,
            "ping",
            ts4::frontend::ReceiverMethodProofKind::ClassMethod,
            ReceiverMethodSlotGuard::new(43, ReceiverMethodSlotGuardKind::ClassMethodSlot),
        )],
    )
    .expect("nested-block frontend function should lower");
    let mir = lower_hir_to_mir(&lowered.hir).expect("frontend HIR should lower to MIR");
    let lowered_facts = lowered
        .call_sites
        .iter()
        .map(|site| site.with_target(KnownCallTarget::ManagedFunction(244)))
        .collect::<Vec<_>>();
    let external = lower_checked_call_target_evidence(&checked, &lowered_facts);

    let optimized = optimize_mir_with_call_target_evidence(&mir, &external)
        .expect("optimization with branching frontend-lowered call site should succeed");
    assert_eq!(optimized.summary.devirtualized_managed_calls, 1);
    assert_eq!(
        source
            .text_for_span(lowered.call_sites[0].span())
            .expect("call-site span should resolve")
            .trim(),
        "service.ping"
    );
    assert!(optimized.function.blocks.iter().any(|block| {
        block.instructions.iter().any(|instruction| {
            matches!(
                instruction.kind,
                MirInstructionKind::Call {
                    target: CallTarget::ManagedFunction(244),
                    abi: CallAbi::Managed,
                    ..
                }
            )
        })
    }));
}

#[test]
fn frontend_assignment_join_lowering_emits_merge_values_and_devirtualizes_member_calls() {
    let (source, parsed, bound, checked) = parsed_checked_typescript_script(
        "class Service {\n\
           ping(value: number): number { return value; }\n\
         }\n\
         function invoke(primary: Service, fallback: Service, flag: number, payload: number) {\n\
           let selected: Service = primary;\n\
           if (flag) {\n\
             selected = fallback;\n\
           }\n\
           return selected.ping(payload);\n\
         }\n",
    );
    let service_symbol = bound
        .resolve_symbol(bound.root_scope, "Service")
        .expect("class symbol should bind");
    let lowered = lower_frontend_function_to_hir(
        &source,
        &parsed,
        &checked,
        "invoke",
        &[FrontendMemberSlotBinding::new(
            service_symbol,
            "ping",
            ts4::frontend::ReceiverMethodProofKind::ClassMethod,
            ReceiverMethodSlotGuard::new(61, ReceiverMethodSlotGuardKind::ClassMethodSlot),
        )],
    )
    .expect("assignment-joining frontend function should lower");

    assert_eq!(lowered.hir.blocks.len(), 3);
    assert!(matches!(
        lowered.hir.blocks[2].operations[0].kind,
        HirOperationKind::MergeValue { ref inputs }
            if inputs == &vec![
                (BlockId::new(0), ValueId::new(1)),
                (BlockId::new(1), ValueId::new(2)),
            ]
    ));
    assert!(matches!(
        lowered.hir.blocks[2].operations[1].kind,
        HirOperationKind::LoadLocation {
            base,
            location: MemoryLocation::Field(field_id),
        } if base == ValueId::new(5) && field_id == FieldId::new(61)
    ));

    let mir = lower_hir_to_mir(&lowered.hir).expect("frontend HIR should lower to MIR");
    assert!(matches!(
        mir.blocks[2].instructions[0].kind,
        MirInstructionKind::MergeValue { ref inputs }
            if inputs == &vec![
                (BlockId::new(0), ValueId::new(1)),
                (BlockId::new(1), ValueId::new(2)),
            ]
    ));

    let lowered_facts = lowered
        .call_sites
        .iter()
        .map(|site| site.with_target(KnownCallTarget::ManagedFunction(311)))
        .collect::<Vec<_>>();
    let external = lower_checked_call_target_evidence(&checked, &lowered_facts);
    let optimized = optimize_mir_with_call_target_evidence(&mir, &external)
        .expect("optimization with joined frontend-lowered member call should succeed");

    assert_eq!(optimized.summary.devirtualized_managed_calls, 1);
    assert!(matches!(
        optimized.function.blocks[2].instructions[2].kind,
        MirInstructionKind::Call {
            target: CallTarget::ManagedFunction(311),
            abi: CallAbi::Managed,
            ..
        }
    ));
}

#[test]
fn frontend_conditional_expression_lowering_merges_values_and_devirtualizes_member_calls() {
    let (source, parsed, bound, checked) = parsed_checked_typescript_script(
        "class Service {\n\
           ping(value: number): number { return value; }\n\
         }\n\
         function invoke(service: Service, flag: number, payload: number) {\n\
           return flag ? service.ping(payload) : payload;\n\
         }\n",
    );
    let service_symbol = bound
        .resolve_symbol(bound.root_scope, "Service")
        .expect("class symbol should bind");
    let lowered = lower_frontend_function_to_hir(
        &source,
        &parsed,
        &checked,
        "invoke",
        &[FrontendMemberSlotBinding::new(
            service_symbol,
            "ping",
            ts4::frontend::ReceiverMethodProofKind::ClassMethod,
            ReceiverMethodSlotGuard::new(63, ReceiverMethodSlotGuardKind::ClassMethodSlot),
        )],
    )
    .expect("conditional-expression frontend function should lower");

    assert_eq!(lowered.hir.blocks.len(), 4);
    assert_eq!(lowered.call_sites.len(), 1);
    assert_eq!(
        source
            .text_for_span(lowered.call_sites[0].span())
            .expect("call-site span should resolve")
            .trim(),
        "service.ping"
    );
    assert!(matches!(
        lowered.hir.blocks[0].terminator.kind,
        HirTerminatorKind::Branch {
            condition,
            then_target,
            else_target,
        } if condition == ValueId::new(2)
            && then_target == BlockId::new(1)
            && else_target == BlockId::new(2)
    ));
    assert!(matches!(
        lowered.hir.blocks[3].operations[0].kind,
        HirOperationKind::MergeValue { ref inputs }
            if inputs == &vec![
                (BlockId::new(1), ValueId::new(5)),
                (BlockId::new(2), ValueId::new(3)),
            ]
    ));
    assert!(matches!(
        lowered.hir.blocks[3].terminator.kind,
        HirTerminatorKind::Return {
            value: Some(value)
        } if value == ValueId::new(6)
    ));

    let mir = lower_hir_to_mir(&lowered.hir).expect("frontend HIR should lower to MIR");
    let lowered_facts = lowered
        .call_sites
        .iter()
        .map(|site| site.with_target(KnownCallTarget::ManagedFunction(313)))
        .collect::<Vec<_>>();
    let external = lower_checked_call_target_evidence(&checked, &lowered_facts);
    let optimized = optimize_mir_with_call_target_evidence(&mir, &external)
        .expect("optimization with conditional-expression member call should succeed");

    assert_eq!(optimized.summary.devirtualized_managed_calls, 1);
    assert!(optimized.function.blocks.iter().any(|block| {
        block.instructions.iter().any(|instruction| {
            matches!(
                instruction.kind,
                MirInstructionKind::Call {
                    target: CallTarget::ManagedFunction(313),
                    abi: CallAbi::Managed,
                    ..
                }
            )
        })
    }));
}

#[test]
fn frontend_short_circuit_and_lowering_merges_values_and_devirtualizes_member_calls() {
    let (source, parsed, bound, checked) = parsed_checked_typescript_script(
        "class Service {\n\
           ping(value: number): number { return value; }\n\
         }\n\
         function invoke(service: Service, flag: number, payload: number) {\n\
           return flag && service.ping(payload);\n\
         }\n",
    );
    let service_symbol = bound
        .resolve_symbol(bound.root_scope, "Service")
        .expect("class symbol should bind");
    let lowered = lower_frontend_function_to_hir(
        &source,
        &parsed,
        &checked,
        "invoke",
        &[FrontendMemberSlotBinding::new(
            service_symbol,
            "ping",
            ts4::frontend::ReceiverMethodProofKind::ClassMethod,
            ReceiverMethodSlotGuard::new(65, ReceiverMethodSlotGuardKind::ClassMethodSlot),
        )],
    )
    .expect("short-circuit-and frontend function should lower");

    assert_eq!(lowered.hir.blocks.len(), 3);
    assert_eq!(lowered.call_sites.len(), 1);
    assert_eq!(
        source
            .text_for_span(lowered.call_sites[0].span())
            .expect("call-site span should resolve")
            .trim(),
        "service.ping"
    );
    assert!(matches!(
        lowered.hir.blocks[0].terminator.kind,
        HirTerminatorKind::Branch {
            condition,
            then_target,
            else_target,
        } if condition == ValueId::new(2)
            && then_target == BlockId::new(1)
            && else_target == BlockId::new(2)
    ));
    assert!(matches!(
        lowered.hir.blocks[2].operations[0].kind,
        HirOperationKind::MergeValue { ref inputs }
            if inputs == &vec![
                (BlockId::new(0), ValueId::new(2)),
                (BlockId::new(1), ValueId::new(5)),
            ]
    ));

    let mir = lower_hir_to_mir(&lowered.hir).expect("frontend HIR should lower to MIR");
    let lowered_facts = lowered
        .call_sites
        .iter()
        .map(|site| site.with_target(KnownCallTarget::ManagedFunction(317)))
        .collect::<Vec<_>>();
    let external = lower_checked_call_target_evidence(&checked, &lowered_facts);
    let optimized = optimize_mir_with_call_target_evidence(&mir, &external)
        .expect("optimization with short-circuit-and member call should succeed");

    assert_eq!(optimized.summary.devirtualized_managed_calls, 1);
    assert!(optimized.function.blocks.iter().any(|block| {
        block.instructions.iter().any(|instruction| {
            matches!(
                instruction.kind,
                MirInstructionKind::Call {
                    target: CallTarget::ManagedFunction(317),
                    abi: CallAbi::Managed,
                    ..
                }
            )
        })
    }));
}

#[test]
fn frontend_short_circuit_or_lowering_short_circuits_before_member_calls() {
    let (source, parsed, bound, checked) = parsed_checked_typescript_script(
        "class Service {\n\
           ping(value: number): number { return value; }\n\
         }\n\
         function invoke(service: Service, flag: number, payload: number) {\n\
           return flag || service.ping(payload);\n\
         }\n",
    );
    let service_symbol = bound
        .resolve_symbol(bound.root_scope, "Service")
        .expect("class symbol should bind");
    let lowered = lower_frontend_function_to_hir(
        &source,
        &parsed,
        &checked,
        "invoke",
        &[FrontendMemberSlotBinding::new(
            service_symbol,
            "ping",
            ts4::frontend::ReceiverMethodProofKind::ClassMethod,
            ReceiverMethodSlotGuard::new(69, ReceiverMethodSlotGuardKind::ClassMethodSlot),
        )],
    )
    .expect("short-circuit-or frontend function should lower");

    assert_eq!(lowered.hir.blocks.len(), 3);
    assert_eq!(lowered.call_sites.len(), 1);
    assert_eq!(
        source
            .text_for_span(lowered.call_sites[0].span())
            .expect("call-site span should resolve")
            .trim(),
        "service.ping"
    );
    assert!(matches!(
        lowered.hir.blocks[0].terminator.kind,
        HirTerminatorKind::Branch {
            condition,
            then_target,
            else_target,
        } if condition == ValueId::new(2)
            && then_target == BlockId::new(2)
            && else_target == BlockId::new(1)
    ));
    assert!(matches!(
        lowered.hir.blocks[2].operations[0].kind,
        HirOperationKind::MergeValue { ref inputs }
            if inputs == &vec![
                (BlockId::new(0), ValueId::new(2)),
                (BlockId::new(1), ValueId::new(5)),
            ]
    ));
}

#[test]
fn frontend_for_loop_update_expressions_carry_induction_variables_through_header_merges() {
    let (source, parsed, _, checked) = parsed_checked_typescript_script(
        "function sum(limit: number) {\n\
           let total: number = 0;\n\
           for (let i: number = 0; i < limit; ++i) {\n\
             total = total + i;\n\
           }\n\
           return total;\n\
         }\n",
    );

    let lowered = lower_frontend_function_to_hir(&source, &parsed, &checked, "sum", &[])
        .expect("for-loop frontend lowering should succeed");
    verify_hir_function(&lowered.hir).expect("for-loop HIR should verify");

    assert_eq!(hir_merge_results(&lowered.hir).len(), 2);

    let mir = lower_hir_to_mir(&lowered.hir).expect("for-loop HIR should lower to MIR");
    verify_mir_function(&mir).expect("for-loop MIR should verify");
    assert_eq!(mir_merge_results(&mir).len(), 2);
}

#[test]
fn frontend_switch_member_call_lowering_handles_fallthrough_and_devirtualizes_clause_calls() {
    let (source, parsed, bound, checked) = parsed_checked_typescript_script(
        "class Service {\n\
           ping(value: number): number { return value; }\n\
         }\n\
         function invoke(primary: Service, fallback: Service, mode: number, payload: number) {\n\
           let selected: Service = primary;\n\
           switch (mode) {\n\
             case 0:\n\
               selected = fallback;\n\
             case 1:\n\
               return selected.ping(payload);\n\
             default:\n\
               return payload;\n\
           }\n\
         }\n",
    );
    let service_symbol = bound
        .resolve_symbol(bound.root_scope, "Service")
        .expect("class symbol should bind");
    let lowered = lower_frontend_function_to_hir(
        &source,
        &parsed,
        &checked,
        "invoke",
        &[FrontendMemberSlotBinding::new(
            service_symbol,
            "ping",
            ts4::frontend::ReceiverMethodProofKind::ClassMethod,
            ReceiverMethodSlotGuard::new(67, ReceiverMethodSlotGuardKind::ClassMethodSlot),
        )],
    )
    .expect("switch frontend function should lower");

    assert_eq!(lowered.call_sites.len(), 1);
    assert_eq!(
        source
            .text_for_span(lowered.call_sites[0].span())
            .expect("call-site span should resolve")
            .trim(),
        "selected.ping"
    );
    assert!(lowered.hir.blocks.iter().any(|block| {
        block
            .operations
            .iter()
            .any(|operation| matches!(operation.kind, HirOperationKind::MergeValue { .. }))
    }));

    let mir = lower_hir_to_mir(&lowered.hir).expect("frontend HIR should lower to MIR");
    assert!(mir.blocks.iter().any(|block| {
        block
            .instructions
            .iter()
            .any(|instruction| matches!(instruction.kind, MirInstructionKind::MergeValue { .. }))
    }));

    let lowered_facts = lowered
        .call_sites
        .iter()
        .map(|site| site.with_target(KnownCallTarget::ManagedFunction(337)))
        .collect::<Vec<_>>();
    let external = lower_checked_call_target_evidence(&checked, &lowered_facts);
    let optimized = optimize_mir_with_call_target_evidence(&mir, &external)
        .expect("optimization with switch-lowered member call should succeed");

    assert_eq!(optimized.summary.devirtualized_managed_calls, 1);
    assert!(optimized.function.blocks.iter().any(|block| {
        block.instructions.iter().any(|instruction| {
            matches!(
                instruction.kind,
                MirInstructionKind::Call {
                    target: CallTarget::ManagedFunction(337),
                    abi: CallAbi::Managed,
                    ..
                }
            )
        })
    }));
}

#[test]
fn frontend_do_while_member_call_lowering_threads_loop_carried_aliases() {
    let (source, parsed, bound, checked) = parsed_checked_typescript_script(
        "class Service {\n\
           ping(value: number): number { return value; }\n\
         }\n\
         function invoke(primary: Service, fallback: Service, flag: number, payload: number) {\n\
           let selected: Service = primary;\n\
           do {\n\
             if (flag) {\n\
               selected = fallback;\n\
             }\n\
           } while (flag);\n\
           return selected.ping(payload);\n\
         }\n",
    );
    let service_symbol = bound
        .resolve_symbol(bound.root_scope, "Service")
        .expect("class symbol should bind");
    let lowered = lower_frontend_function_to_hir(
        &source,
        &parsed,
        &checked,
        "invoke",
        &[FrontendMemberSlotBinding::new(
            service_symbol,
            "ping",
            ts4::frontend::ReceiverMethodProofKind::ClassMethod,
            ReceiverMethodSlotGuard::new(71, ReceiverMethodSlotGuardKind::ClassMethodSlot),
        )],
    )
    .expect("do-while frontend function should lower");

    assert_eq!(lowered.call_sites.len(), 1);
    assert_eq!(
        source
            .text_for_span(lowered.call_sites[0].span())
            .expect("call-site span should resolve")
            .trim(),
        "selected.ping"
    );
    assert!(lowered.hir.blocks.iter().any(|block| {
        block
            .operations
            .iter()
            .any(|operation| matches!(operation.kind, HirOperationKind::MergeValue { .. }))
    }));

    let mir = lower_hir_to_mir(&lowered.hir).expect("frontend HIR should lower to MIR");
    let lowered_facts = lowered
        .call_sites
        .iter()
        .map(|site| site.with_target(KnownCallTarget::ManagedFunction(341)))
        .collect::<Vec<_>>();
    let external = lower_checked_call_target_evidence(&checked, &lowered_facts);
    let optimized = optimize_mir_with_call_target_evidence(&mir, &external)
        .expect("optimization with do-while-lowered member call should succeed");

    assert_eq!(optimized.summary.devirtualized_managed_calls, 1);
    assert!(optimized.function.blocks.iter().any(|block| {
        block.instructions.iter().any(|instruction| {
            matches!(
                instruction.kind,
                MirInstructionKind::Call {
                    target: CallTarget::ManagedFunction(341),
                    abi: CallAbi::Managed,
                    ..
                }
            )
        })
    }));
}

#[test]
fn frontend_labeled_block_member_call_lowering_handles_shadowing_and_labeled_breaks() {
    let (source, parsed, bound, checked) = parsed_checked_typescript_script(
        "class Service {\n\
           ping(value: number): number { return value; }\n\
         }\n\
         function invoke(primary: Service, fallback: Service, flag: number, payload: number) {\n\
           let selected: Service = primary;\n\
           choose: {\n\
             const selected: Service = fallback;\n\
             if (flag) {\n\
               break choose;\n\
             }\n\
             return selected.ping(payload);\n\
           }\n\
           return selected.ping(payload);\n\
         }\n",
    );
    let service_symbol = bound
        .resolve_symbol(bound.root_scope, "Service")
        .expect("class symbol should bind");
    let lowered = lower_frontend_function_to_hir(
        &source,
        &parsed,
        &checked,
        "invoke",
        &[FrontendMemberSlotBinding::new(
            service_symbol,
            "ping",
            ts4::frontend::ReceiverMethodProofKind::ClassMethod,
            ReceiverMethodSlotGuard::new(73, ReceiverMethodSlotGuardKind::ClassMethodSlot),
        )],
    )
    .expect("labeled block frontend function should lower");

    assert_eq!(lowered.call_sites.len(), 2);
    assert!(lowered.call_sites.iter().all(|site| {
        source
            .text_for_span(site.span())
            .expect("call-site span should resolve")
            .trim()
            == "selected.ping"
    }));

    let mir = lower_hir_to_mir(&lowered.hir).expect("frontend HIR should lower to MIR");
    let lowered_facts = lowered
        .call_sites
        .iter()
        .map(|site| site.with_target(KnownCallTarget::ManagedFunction(353)))
        .collect::<Vec<_>>();
    let external = lower_checked_call_target_evidence(&checked, &lowered_facts);
    let optimized = optimize_mir_with_call_target_evidence(&mir, &external)
        .expect("optimization with labeled-block frontend-lowered call sites should succeed");

    assert_eq!(optimized.summary.devirtualized_managed_calls, 2);
    let devirtualized_calls = optimized
        .function
        .blocks
        .iter()
        .flat_map(|block| block.instructions.iter())
        .filter(|instruction| {
            matches!(
                instruction.kind,
                MirInstructionKind::Call {
                    target: CallTarget::ManagedFunction(353),
                    abi: CallAbi::Managed,
                    ..
                }
            )
        })
        .count();
    assert_eq!(devirtualized_calls, 2);
}

#[test]
fn frontend_labeled_while_member_call_lowering_handles_labeled_continue_backedges() {
    let (source, parsed, bound, checked) = parsed_checked_typescript_script(
        "class Service {\n\
           ping(value: number): number { return value; }\n\
         }\n\
         function invoke(primary: Service, fallback: Service, flag: number, payload: number) {\n\
           let selected: Service = primary;\n\
           outer: while (flag) {\n\
             selected = fallback;\n\
             flag = 0;\n\
             continue outer;\n\
           }\n\
           return selected.ping(payload);\n\
         }\n",
    );
    let service_symbol = bound
        .resolve_symbol(bound.root_scope, "Service")
        .expect("class symbol should bind");
    let lowered = lower_frontend_function_to_hir(
        &source,
        &parsed,
        &checked,
        "invoke",
        &[FrontendMemberSlotBinding::new(
            service_symbol,
            "ping",
            ts4::frontend::ReceiverMethodProofKind::ClassMethod,
            ReceiverMethodSlotGuard::new(79, ReceiverMethodSlotGuardKind::ClassMethodSlot),
        )],
    )
    .expect("labeled while frontend function should lower");

    assert_eq!(lowered.call_sites.len(), 1);
    assert!(lowered.hir.blocks.iter().any(|block| {
        block
            .operations
            .iter()
            .any(|operation| matches!(operation.kind, HirOperationKind::MergeValue { .. }))
    }));

    let mir = lower_hir_to_mir(&lowered.hir).expect("frontend HIR should lower to MIR");
    assert!(mir.blocks.iter().any(|block| {
        block
            .instructions
            .iter()
            .any(|instruction| matches!(instruction.kind, MirInstructionKind::MergeValue { .. }))
    }));

    let lowered_facts = lowered
        .call_sites
        .iter()
        .map(|site| site.with_target(KnownCallTarget::ManagedFunction(359)))
        .collect::<Vec<_>>();
    let external = lower_checked_call_target_evidence(&checked, &lowered_facts);
    let optimized = optimize_mir_with_call_target_evidence(&mir, &external)
        .expect("optimization with labeled-while frontend-lowered call site should succeed");

    assert_eq!(optimized.summary.devirtualized_managed_calls, 1);
    assert!(optimized.function.blocks.iter().any(|block| {
        block.instructions.iter().any(|instruction| {
            matches!(
                instruction.kind,
                MirInstructionKind::Call {
                    target: CallTarget::ManagedFunction(359),
                    abi: CallAbi::Managed,
                    ..
                }
            )
        })
    }));
}

#[test]
fn frontend_while_loop_lowering_to_lir_preserves_loop_carried_merges() {
    let (source, parsed, _, checked) = parsed_checked_typescript_script(
        "function accumulate(limit: number) {\n\
           let total: number = 0;\n\
           let index: number = 0;\n\
           while (index < limit) {\n\
             total = total + index;\n\
             index = index + 1;\n\
           }\n\
           return total;\n\
         }\n",
    );
    let lowered = lower_frontend_function_to_hir(&source, &parsed, &checked, "accumulate", &[])
        .expect("while-loop frontend function should lower");

    let mir = lower_hir_to_mir(&lowered.hir).expect("frontend HIR should lower to MIR");
    assert!(mir.blocks.iter().any(|block| {
        block
            .instructions
            .iter()
            .any(|instruction| matches!(instruction.kind, MirInstructionKind::MergeValue { .. }))
    }));

    let lir = lower_mir_to_lir(&mir).expect("loop-carried MIR should lower to LIR");
    assert!(lir.blocks.iter().any(|block| {
        block
            .instructions
            .iter()
            .any(|instruction| matches!(instruction, LirInstruction::MergeValue { .. }))
    }));
}

#[test]
fn frontend_arithmetic_assignments_and_division_lower_to_lir() {
    let (source, parsed, _, checked) = parsed_checked_typescript_script(
        "function compute(lhs: number, rhs: number) {\n\
           let total: number = lhs;\n\
           total += rhs;\n\
           total %= 5;\n\
           return total / 2;\n\
         }\n",
    );
    let lowered = lower_frontend_function_to_hir(&source, &parsed, &checked, "compute", &[])
        .expect("arithmetic frontend function should lower");
    let mir = lower_hir_to_mir(&lowered.hir).expect("frontend HIR should lower to MIR");

    assert!(mir.blocks.iter().any(|block| {
        block.instructions.iter().any(|instruction| {
            matches!(
                instruction.kind,
                MirInstructionKind::BinaryI32 {
                    op: I32BinaryOp::Add,
                    ..
                }
            )
        })
    }));
    assert!(mir.blocks.iter().any(|block| {
        block.instructions.iter().any(|instruction| {
            matches!(
                instruction.kind,
                MirInstructionKind::BinaryI32 {
                    op: I32BinaryOp::Rem,
                    ..
                }
            )
        })
    }));
    assert!(mir.blocks.iter().any(|block| {
        block.instructions.iter().any(|instruction| {
            matches!(
                instruction.kind,
                MirInstructionKind::BinaryI32 {
                    op: I32BinaryOp::Div,
                    ..
                }
            )
        })
    }));

    let lir = lower_mir_to_lir(&mir).expect("arithmetic MIR should lower to LIR");
    assert!(lir.blocks.iter().any(|block| {
        block.instructions.iter().any(|instruction| {
            matches!(
                instruction,
                LirInstruction::BinaryI32 {
                    op: I32BinaryOp::Div,
                    ..
                }
            )
        })
    }));
}

#[test]
fn frontend_shift_operations_lower_to_lir() {
    let (source, parsed, _, checked) = parsed_checked_typescript_script(
        "function compute(lhs: number, rhs: number) {\n\
           let value: number = lhs;\n\
           value <<= rhs;\n\
           value >>= 1;\n\
           return value >>> 2;\n\
         }\n",
    );
    let lowered = lower_frontend_function_to_hir(&source, &parsed, &checked, "compute", &[])
        .expect("shift frontend function should lower");
    let mir = lower_hir_to_mir(&lowered.hir).expect("frontend HIR should lower to MIR");

    assert!(mir.blocks.iter().any(|block| {
        block.instructions.iter().any(|instruction| {
            matches!(
                instruction.kind,
                MirInstructionKind::BinaryI32 {
                    op: I32BinaryOp::Shl,
                    ..
                }
            )
        })
    }));
    assert!(mir.blocks.iter().any(|block| {
        block.instructions.iter().any(|instruction| {
            matches!(
                instruction.kind,
                MirInstructionKind::BinaryI32 {
                    op: I32BinaryOp::Shr,
                    ..
                }
            )
        })
    }));
    assert!(mir.blocks.iter().any(|block| {
        block.instructions.iter().any(|instruction| {
            matches!(
                instruction.kind,
                MirInstructionKind::BinaryI32 {
                    op: I32BinaryOp::Ushr,
                    ..
                }
            )
        })
    }));

    let lir = lower_mir_to_lir(&mir).expect("shift MIR should lower to LIR");
    assert!(lir.blocks.iter().any(|block| {
        block.instructions.iter().any(|instruction| {
            matches!(
                instruction,
                LirInstruction::BinaryI32 {
                    op: I32BinaryOp::Ushr,
                    ..
                }
            )
        })
    }));
}

#[test]
fn frontend_typed_unary_operations_lower_to_lir() {
    let (source, parsed, _, checked) = parsed_checked_typescript_script(
        "function compute(value: number, flag: boolean, obj: { value: number }) {\n\
           let neg: number = -value;\n\
           let inverted: number = ~neg;\n\
           let truthy: boolean = !flag;\n\
           let kind: string = typeof value;\n\
           void obj;\n\
           return truthy ? inverted : neg;\n\
         }\n",
    );
    let lowered = lower_frontend_function_to_hir_with_string_pool(
        &source,
        &parsed,
        &checked,
        "compute",
        &[],
        Rc::new(RefCell::new(FrontendStringLiteralPool::default())),
    )
    .expect("typed unary frontend function should lower");
    let mir = lower_hir_to_mir(&lowered.hir).expect("frontend HIR should lower to MIR");

    assert!(mir.blocks.iter().any(|block| {
        block.instructions.iter().any(|instruction| {
            matches!(
                instruction.kind,
                MirInstructionKind::NegF64 { .. }
            )
        })
    }));
    assert!(mir.blocks.iter().any(|block| {
        block.instructions.iter().any(|instruction| {
            matches!(
                instruction.kind,
                MirInstructionKind::BinaryI32 {
                    op: I32BinaryOp::BitXor,
                    ..
                }
            )
        })
    }));
    assert!(mir.blocks.iter().any(|block| {
        block.instructions.iter().any(|instruction| {
            matches!(
                instruction.kind,
                MirInstructionKind::BinaryI32 {
                    op: I32BinaryOp::Eq,
                    ..
                }
            )
        })
    }));

    let lir = lower_mir_to_lir(&mir).expect("typed unary MIR should lower to LIR");
    assert!(lir.blocks.iter().any(|block| {
        block.instructions.iter().any(|instruction| {
            matches!(instruction, LirInstruction::NegF64 { .. })
        })
    }));
    assert!(lir.blocks.iter().any(|block| {
        block.instructions.iter().any(|instruction| {
            matches!(
                instruction,
                LirInstruction::BinaryI32 {
                    op: I32BinaryOp::BitXor,
                    ..
                }
            )
        })
    }));
    assert!(lir.blocks.iter().any(|block| {
        block.instructions.iter().any(|instruction| {
            matches!(instruction, LirInstruction::ToInt32F64 { .. })
        })
    }));
    assert!(lir.blocks.iter().any(|block| {
        block.instructions.iter().any(|instruction| {
            matches!(instruction, LirInstruction::I32ToF64 { .. })
        })
    }));
}

#[test]
fn frontend_exact_number_bitwise_and_shift_lower_through_word32_conversions() {
    let (source, parsed, _, checked) = parsed_checked_typescript_script(
        "function compute(a: number, b: number) {\n\
           let inverted: number = ~a;\n\
           let masked: number = inverted & b;\n\
           let shifted: number = a >>> b;\n\
           return masked + shifted;\n\
         }\n",
    );
    let lowered = lower_frontend_function_to_hir_with_string_pool(
        &source,
        &parsed,
        &checked,
        "compute",
        &[],
        Rc::new(RefCell::new(FrontendStringLiteralPool::default())),
    )
    .expect("typed bitwise frontend function should lower");
    let mir = lower_hir_to_mir(&lowered.hir).expect("typed bitwise HIR should lower to MIR");
    let lir = lower_mir_to_lir(&mir).expect("typed bitwise MIR should lower to LIR");

    assert!(mir.blocks.iter().any(|block| {
        block.instructions.iter().any(|instruction| {
            matches!(instruction.kind, MirInstructionKind::ToInt32F64 { .. })
        })
    }));
    assert!(mir.blocks.iter().any(|block| {
        block.instructions.iter().any(|instruction| {
            matches!(instruction.kind, MirInstructionKind::I32ToF64 { .. })
        })
    }));
    assert!(mir.blocks.iter().any(|block| {
        block.instructions.iter().any(|instruction| {
            matches!(instruction.kind, MirInstructionKind::U32ToF64 { .. })
        })
    }));
    assert!(mir.blocks.iter().any(|block| {
        block.instructions.iter().any(|instruction| {
            matches!(
                instruction.kind,
                MirInstructionKind::BinaryI32 {
                    op: I32BinaryOp::BitAnd,
                    ..
                }
            )
        })
    }));
    assert!(mir.blocks.iter().any(|block| {
        block.instructions.iter().any(|instruction| {
            matches!(
                instruction.kind,
                MirInstructionKind::BinaryI32 {
                    op: I32BinaryOp::Ushr,
                    ..
                }
            )
        })
    }));

    assert!(lir.blocks.iter().any(|block| {
        block.instructions.iter().any(|instruction| {
            matches!(instruction, LirInstruction::ToInt32F64 { .. })
        })
    }));
    assert!(lir.blocks.iter().any(|block| {
        block.instructions.iter().any(|instruction| {
            matches!(instruction, LirInstruction::I32ToF64 { .. })
        })
    }));
    assert!(lir.blocks.iter().any(|block| {
        block.instructions.iter().any(|instruction| {
            matches!(instruction, LirInstruction::U32ToF64 { .. })
        })
    }));
}

#[test]
fn frontend_exact_numbers_lower_to_native_f64_ir_instead_of_runtime_helpers() {
    let (source, parsed, _, checked) = parsed_checked_typescript_script(
        "function compute(a: number, b: number, flag: number) {\n\
                     let neg: number = -a;\n\
                     let sum: number = neg + b;\n\
                     let scaled: number = sum * 2.5;\n\
                     let remain: number = scaled % 3;\n\
                     let ordered: boolean = remain >= 1.5;\n\
                     let truthy: boolean = !flag;\n\
           return truthy || ordered ? remain : scaled / 2;\n\
         }\n",
    );
    let lowered = lower_frontend_function_to_hir_with_string_pool(
        &source,
        &parsed,
        &checked,
        "compute",
        &[],
        Rc::new(RefCell::new(FrontendStringLiteralPool::default())),
    )
    .expect("exact-number frontend function should lower");
    verify_hir_function(&lowered.hir).expect("exact-number HIR should verify");

    assert!(lowered.call_sites.is_empty(), "{:#?}", lowered.call_sites);
    assert!(lowered.hir.blocks.iter().any(|block| {
        block.operations.iter().any(|operation| {
            matches!(operation.kind, HirOperationKind::ConstantF64(bits) if f64::from_bits(bits) == 2.5)
        })
    }));
    assert!(lowered.hir.blocks.iter().any(|block| {
        block.operations.iter().any(|operation| {
            matches!(
                operation.kind,
                HirOperationKind::BinaryF64 {
                    op: F64BinaryOp::Add,
                    ..
                }
            )
        })
    }));
    assert!(lowered.hir.blocks.iter().any(|block| {
        block.operations.iter().any(|operation| {
            matches!(
                operation.kind,
                HirOperationKind::BinaryF64 {
                    op: F64BinaryOp::Mul,
                    ..
                }
            )
        })
    }));
    assert!(lowered.hir.blocks.iter().any(|block| {
        block.operations.iter().any(|operation| {
            matches!(
                operation.kind,
                HirOperationKind::BinaryF64 {
                    op: F64BinaryOp::Rem,
                    ..
                }
            )
        })
    }));
    assert!(lowered.hir.blocks.iter().any(|block| {
        block.operations.iter().any(|operation| {
            matches!(
                operation.kind,
                HirOperationKind::BinaryF64 {
                    op: F64BinaryOp::Div,
                    ..
                }
            )
        })
    }));
    assert!(lowered.hir.blocks.iter().any(|block| {
        block.operations.iter().any(|operation| {
            matches!(operation.kind, HirOperationKind::NegF64 { .. })
        })
    }));
    assert!(lowered.hir.blocks.iter().any(|block| {
        block.operations.iter().any(|operation| {
            matches!(operation.kind, HirOperationKind::TruthyF64 { .. })
        })
    }));
    assert!(lowered.hir.blocks.iter().any(|block| {
        block.operations.iter().any(|operation| {
            matches!(
                operation.kind,
                HirOperationKind::CompareF64 {
                    op: F64CompareOp::Ge,
                    ..
                }
            )
        })
    }));
    assert!(!lowered.hir.blocks.iter().any(|block| {
        block.operations.iter().any(|operation| {
            matches!(operation.kind, HirOperationKind::Call { .. })
        })
    }));

    let mir = lower_hir_to_mir(&lowered.hir).expect("exact-number HIR should lower to MIR");
    verify_mir_function(&mir).expect("exact-number MIR should verify");
    assert!(mir.blocks.iter().any(|block| {
        block.instructions.iter().any(|instruction| {
            matches!(instruction.kind, MirInstructionKind::ConstantF64(bits) if f64::from_bits(bits) == 2.5)
        })
    }));
    assert!(mir.blocks.iter().any(|block| {
        block.instructions.iter().any(|instruction| {
            matches!(
                instruction.kind,
                MirInstructionKind::BinaryF64 {
                    op: F64BinaryOp::Add,
                    ..
                }
            )
        })
    }));
    assert!(mir.blocks.iter().any(|block| {
        block.instructions.iter().any(|instruction| {
            matches!(
                instruction.kind,
                MirInstructionKind::CompareF64 {
                    op: F64CompareOp::Ge,
                    ..
                }
            )
        })
    }));
    assert!(mir.blocks.iter().any(|block| {
        block.instructions.iter().any(|instruction| {
            matches!(instruction.kind, MirInstructionKind::NegF64 { .. })
        })
    }));
    assert!(mir.blocks.iter().any(|block| {
        block.instructions.iter().any(|instruction| {
            matches!(instruction.kind, MirInstructionKind::TruthyF64 { .. })
        })
    }));
    assert!(!mir.blocks.iter().any(|block| {
        block.instructions.iter().any(|instruction| {
            matches!(instruction.kind, MirInstructionKind::Call { .. })
        })
    }));
    let lir = lower_mir_to_lir(&mir).expect("exact-number MIR should lower to LIR");
    assert!(lir.blocks.iter().any(|block| {
        block.instructions.iter().any(|instruction| {
            matches!(instruction, LirInstruction::ConstantF64 { value_bits, .. } if f64::from_bits(*value_bits) == 2.5)
        })
    }));
    assert!(lir.blocks.iter().any(|block| {
        block.instructions.iter().any(|instruction| {
            matches!(
                instruction,
                LirInstruction::BinaryF64 {
                    op: F64BinaryOp::Add,
                    ..
                }
            )
        })
    }));
    assert!(lir.blocks.iter().any(|block| {
        block.instructions.iter().any(|instruction| {
            matches!(
                instruction,
                LirInstruction::CompareF64 {
                    op: F64CompareOp::Ge,
                    ..
                }
            )
        })
    }));
    assert!(lir.blocks.iter().any(|block| {
        block.instructions.iter().any(|instruction| {
            matches!(instruction, LirInstruction::NegF64 { .. })
        })
    }));
    assert!(lir.blocks.iter().any(|block| {
        block.instructions.iter().any(|instruction| {
            matches!(instruction, LirInstruction::TruthyF64 { .. })
        })
    }));
    assert!(!lir.blocks.iter().any(|block| {
        block.instructions.iter().any(|instruction| {
            matches!(instruction, LirInstruction::Call(_))
        })
    }));
}

#[test]
fn frontend_inferred_exact_numbers_from_unannotated_returns_lower_to_native_f64_ir() {
    let (source, parsed, _, checked) = parsed_checked_typescript_script(
    "function scale() {\n\
           const seed = 3;\n\
           return seed + 0.5;\n\
     }\n\
         function compute(flag: boolean) {\n\
           const base = scale();\n\
           const neg = -base;\n\
           const adjusted = neg + 1.25;\n\
           return flag ? adjusted : base;\n\
         }\n",
    );
    let lowered = lower_frontend_function_to_hir_with_string_pool(
        &source,
        &parsed,
        &checked,
        "compute",
        &[],
        Rc::new(RefCell::new(FrontendStringLiteralPool::default())),
    )
    .expect("inferred-number frontend function should lower");
    verify_hir_function(&lowered.hir).expect("inferred-number HIR should verify");

    assert!(lowered.hir.blocks.iter().any(|block| {
        block.operations.iter().any(|operation| {
            matches!(operation.kind, HirOperationKind::NegF64 { .. })
        })
    }));
    assert!(lowered.hir.blocks.iter().any(|block| {
        block.operations.iter().any(|operation| {
            matches!(
                operation.kind,
                HirOperationKind::BinaryF64 {
                    op: F64BinaryOp::Add,
                    ..
                }
            )
        })
    }));

    let mir = lower_hir_to_mir(&lowered.hir).expect("inferred-number HIR should lower to MIR");
    verify_mir_function(&mir).expect("inferred-number MIR should verify");
    assert!(mir.blocks.iter().any(|block| {
        block.instructions.iter().any(|instruction| {
            matches!(instruction.kind, MirInstructionKind::NegF64 { .. })
        })
    }));
    assert!(mir.blocks.iter().any(|block| {
        block.instructions.iter().any(|instruction| {
            matches!(
                instruction.kind,
                MirInstructionKind::BinaryF64 {
                    op: F64BinaryOp::Add,
                    ..
                }
            )
        })
    }));
}

#[test]
fn frontend_throw_statement_lowers_into_hir_and_mir_throw_terminators() {
    let (source, parsed, _, checked) =
        parsed_checked_typescript_script("function fail(payload: number) {\n  throw payload;\n}\n");
    let lowered = lower_frontend_function_to_hir(&source, &parsed, &checked, "fail", &[])
        .expect("throwing frontend function should lower");

    assert!(matches!(
        lowered.hir.blocks[0].terminator.kind,
        HirTerminatorKind::Throw { value } if value == ValueId::new(1)
    ));
    let mir = lower_hir_to_mir(&lowered.hir).expect("frontend HIR should lower to MIR");
    assert!(matches!(
        mir.blocks[0].terminator.kind,
        MirTerminatorKind::Throw { value } if value == ValueId::new(1)
    ));
}

#[test]
fn optimizer_devirtualizes_jit_entry_calls_through_merge_value_facts() {
    let condition = ValueId::new(1);
    let callee = ValueId::new(2);
    let left = ValueId::new(3);
    let right = ValueId::new(4);
    let merged = ValueId::new(5);
    let payload = ValueId::new(6);
    let result = ValueId::new(7);
    let function = MirFunction {
        name: "jit_entry_devirt_merge".to_string(),
        entry: BlockId::new(0),
        environment: EnvironmentContract::default(),
        blocks: vec![
            MirBlock::new(
                BlockId::new(0),
                vec![
                    MirInstruction::new(
                        Some(condition),
                        MirInstructionKind::LoadArgument { index: 0 },
                        EffectBundle::default(),
                    ),
                    MirInstruction::new(
                        Some(callee),
                        MirInstructionKind::LoadArgument { index: 1 },
                        EffectBundle::default(),
                    ),
                ],
                MirTerminator::new(
                    MirTerminatorKind::Branch {
                        condition,
                        then_target: BlockId::new(1),
                        else_target: BlockId::new(2),
                    },
                    EffectBundle::default(),
                ),
            ),
            MirBlock::new(
                BlockId::new(1),
                vec![MirInstruction::new(
                    Some(left),
                    MirInstructionKind::RefineCallTarget {
                        value: callee,
                        target: KnownCallTarget::JitFragment(501),
                    },
                    EffectBundle::default(),
                )],
                MirTerminator::new(
                    MirTerminatorKind::Jump {
                        target: BlockId::new(3),
                        is_loop_backedge: false,
                    },
                    EffectBundle::default(),
                ),
            ),
            MirBlock::new(
                BlockId::new(2),
                vec![MirInstruction::new(
                    Some(right),
                    MirInstructionKind::RefineCallTarget {
                        value: callee,
                        target: KnownCallTarget::JitFragment(501),
                    },
                    EffectBundle::default(),
                )],
                MirTerminator::new(
                    MirTerminatorKind::Jump {
                        target: BlockId::new(3),
                        is_loop_backedge: false,
                    },
                    EffectBundle::default(),
                ),
            ),
            MirBlock::new(
                BlockId::new(3),
                vec![
                    MirInstruction::new(
                        Some(merged),
                        MirInstructionKind::MergeValue {
                            inputs: vec![(BlockId::new(1), left), (BlockId::new(2), right)],
                        },
                        EffectBundle::default(),
                    ),
                    MirInstruction::new(
                        Some(payload),
                        MirInstructionKind::LoadArgument { index: 2 },
                        EffectBundle::default(),
                    ),
                    MirInstruction::new(
                        Some(result),
                        MirInstructionKind::Call {
                            target: CallTarget::Indirect(merged),
                            abi: CallAbi::JitEntry,
                            args: vec![payload],
                            host_wait: None,
                        },
                        EffectBundle::default().with_safepoint(SafepointBehavior::Call),
                    ),
                ],
                MirTerminator::new(
                    MirTerminatorKind::Return {
                        value: Some(result),
                    },
                    EffectBundle::default(),
                ),
            ),
        ],
    };

    let optimized = optimize_mir(&function).expect("optimization should succeed");
    assert_eq!(optimized.summary.devirtualized_managed_calls, 0);
    assert_eq!(optimized.summary.devirtualized_jit_entry_calls, 1);
    assert_eq!(optimized.summary.devirtualized_jit_callback_calls, 0);
    assert!(matches!(
        optimized.function.blocks[3].instructions[2].kind,
        MirInstructionKind::Call {
            target: CallTarget::JitFragment(501),
            abi: CallAbi::JitEntry,
            ..
        }
    ));
}

#[test]
fn optimizer_devirtualizes_jit_callback_calls_from_exact_managed_targets() {
    let callee = ValueId::new(1);
    let refined = ValueId::new(2);
    let payload = ValueId::new(3);
    let result = ValueId::new(4);
    let function = MirFunction {
        name: "jit_callback_devirt".to_string(),
        entry: BlockId::new(0),
        environment: EnvironmentContract::default(),
        blocks: vec![MirBlock::new(
            BlockId::new(0),
            vec![
                MirInstruction::new(
                    Some(callee),
                    MirInstructionKind::LoadArgument { index: 0 },
                    EffectBundle::default(),
                ),
                MirInstruction::new(
                    Some(refined),
                    MirInstructionKind::RefineCallTarget {
                        value: callee,
                        target: KnownCallTarget::ManagedFunction(91),
                    },
                    EffectBundle::default(),
                ),
                MirInstruction::new(
                    Some(payload),
                    MirInstructionKind::LoadArgument { index: 1 },
                    EffectBundle::default(),
                ),
                MirInstruction::new(
                    Some(result),
                    MirInstructionKind::Call {
                        target: CallTarget::Indirect(refined),
                        abi: CallAbi::JitCallback,
                        args: vec![payload],
                        host_wait: None,
                    },
                    EffectBundle::default().with_safepoint(SafepointBehavior::Call),
                ),
            ],
            MirTerminator::new(
                MirTerminatorKind::Return {
                    value: Some(result),
                },
                EffectBundle::default(),
            ),
        )],
    };

    let optimized = optimize_mir(&function).expect("optimization should succeed");
    assert_eq!(optimized.summary.devirtualized_managed_calls, 0);
    assert_eq!(optimized.summary.devirtualized_jit_entry_calls, 0);
    assert_eq!(optimized.summary.devirtualized_jit_callback_calls, 1);
    assert!(matches!(
        optimized.function.blocks[0].instructions[2].kind,
        MirInstructionKind::Call {
            target: CallTarget::ManagedFunction(91),
            abi: CallAbi::JitCallback,
            ..
        }
    ));

    let lowered = lower_mir_to_lir(&optimized.function).expect("optimized MIR should lower");
    let planned = plan_js_calls(&lowered).expect("jit callback direct call should plan");
    assert_eq!(planned[0].entrypoint, JsCallEntrypoint::JitCallbackDirect);
    assert_eq!(planned[0].target, JsCallTarget::ManagedFunction(91));
}

#[test]
fn mir_to_lir_strips_call_target_refinement_aliases_without_forcing_devirtualization() {
    let callee = ValueId::new(1);
    let refined = ValueId::new(2);
    let payload = ValueId::new(3);
    let result = ValueId::new(4);
    let mir = MirFunction {
        name: "call_target_refinement_passthrough".to_string(),
        entry: BlockId::new(0),
        environment: EnvironmentContract::default(),
        blocks: vec![MirBlock::new(
            BlockId::new(0),
            vec![
                MirInstruction::new(
                    Some(callee),
                    MirInstructionKind::LoadArgument { index: 0 },
                    EffectBundle::default(),
                ),
                MirInstruction::new(
                    Some(refined),
                    MirInstructionKind::RefineCallTarget {
                        value: callee,
                        target: KnownCallTarget::ManagedFunction(77),
                    },
                    EffectBundle::default(),
                ),
                MirInstruction::new(
                    Some(payload),
                    MirInstructionKind::LoadArgument { index: 1 },
                    EffectBundle::default(),
                ),
                MirInstruction::new(
                    Some(result),
                    MirInstructionKind::Call {
                        target: CallTarget::Indirect(refined),
                        abi: CallAbi::Managed,
                        args: vec![payload],
                        host_wait: None,
                    },
                    EffectBundle::default().with_safepoint(SafepointBehavior::Call),
                ),
            ],
            MirTerminator::new(
                MirTerminatorKind::Return {
                    value: Some(result),
                },
                EffectBundle::default(),
            ),
        )],
    };

    let lir = lower_mir_to_lir(&mir).expect("call-target refinement aliases should lower away");
    assert_eq!(lir.blocks[0].instructions.len(), 3);
    assert!(matches!(
        &lir.blocks[0].instructions[2],
        LirInstruction::Call(call)
            if call.target == CallTarget::Indirect(callee) && call.args == vec![payload]
    ));

    let planned = plan_js_calls(&lir).expect("indirect managed call should still plan");
    assert_eq!(planned[0].entrypoint, JsCallEntrypoint::ManagedIndirect);
    assert_eq!(planned[0].target, JsCallTarget::Indirect(callee));
}

#[test]
fn optimizer_retains_first_argument_refinement_but_elides_repeated_guards() {
    let argument = ValueId::new(1);
    let guarded = ValueId::new(2);
    let redundant_non_null = ValueId::new(3);
    let redundant_heap = ValueId::new(4);
    let function = MirFunction {
        name: "argument_refinements".to_string(),
        entry: BlockId::new(0),
        environment: EnvironmentContract::default(),
        blocks: vec![MirBlock::new(
            BlockId::new(0),
            vec![
                MirInstruction::new(
                    Some(argument),
                    MirInstructionKind::LoadArgument { index: 0 },
                    EffectBundle::default(),
                ),
                MirInstruction::new(
                    Some(guarded),
                    MirInstructionKind::RefineValue {
                        value: argument,
                        refinement: ValueRefinement::HeapObject,
                    },
                    EffectBundle::default(),
                ),
                MirInstruction::new(
                    Some(redundant_non_null),
                    MirInstructionKind::RefineValue {
                        value: guarded,
                        refinement: ValueRefinement::NonNull,
                    },
                    EffectBundle::default(),
                ),
                MirInstruction::new(
                    Some(redundant_heap),
                    MirInstructionKind::RefineValue {
                        value: redundant_non_null,
                        refinement: ValueRefinement::HeapObject,
                    },
                    EffectBundle::default(),
                ),
            ],
            MirTerminator::new(
                MirTerminatorKind::Return {
                    value: Some(redundant_heap),
                },
                EffectBundle::default(),
            ),
        )],
    };

    let optimized = optimize_mir(&function).expect("optimization should succeed");
    assert_eq!(optimized.summary.elided_non_null_guards, 1);
    assert_eq!(optimized.summary.elided_type_guards, 1);
    assert_eq!(optimized.function.blocks[0].instructions.len(), 2);
    assert!(matches!(
        optimized.function.blocks[0].instructions[1].kind,
        MirInstructionKind::RefineValue {
            value,
            refinement: ValueRefinement::HeapObject,
        } if value == argument
    ));
    assert!(matches!(
        optimized.function.blocks[0].terminator.kind,
        MirTerminatorKind::Return { value: Some(value) } if value == argument
    ));
}

#[test]
fn optimizer_elides_cross_block_refinements_after_retained_guard() {
    let argument = ValueId::new(1);
    let guarded = ValueId::new(2);
    let redundant_non_null = ValueId::new(3);
    let redundant_heap = ValueId::new(4);
    let function = MirFunction {
        name: "cross_block_guard_refinements".to_string(),
        entry: BlockId::new(0),
        environment: EnvironmentContract::default(),
        blocks: vec![
            MirBlock::new(
                BlockId::new(0),
                vec![
                    MirInstruction::new(
                        Some(argument),
                        MirInstructionKind::LoadArgument { index: 0 },
                        EffectBundle::default(),
                    ),
                    MirInstruction::new(
                        Some(guarded),
                        MirInstructionKind::RefineValue {
                            value: argument,
                            refinement: ValueRefinement::HeapObject,
                        },
                        EffectBundle::default(),
                    ),
                ],
                MirTerminator::new(
                    MirTerminatorKind::Jump {
                        target: BlockId::new(1),
                        is_loop_backedge: false,
                    },
                    EffectBundle::default(),
                ),
            ),
            MirBlock::new(
                BlockId::new(1),
                vec![
                    MirInstruction::new(
                        Some(redundant_non_null),
                        MirInstructionKind::RefineValue {
                            value: guarded,
                            refinement: ValueRefinement::NonNull,
                        },
                        EffectBundle::default(),
                    ),
                    MirInstruction::new(
                        Some(redundant_heap),
                        MirInstructionKind::RefineValue {
                            value: redundant_non_null,
                            refinement: ValueRefinement::HeapObject,
                        },
                        EffectBundle::default(),
                    ),
                ],
                MirTerminator::new(
                    MirTerminatorKind::Return {
                        value: Some(redundant_heap),
                    },
                    EffectBundle::default(),
                ),
            ),
        ],
    };

    let optimized = optimize_mir(&function).expect("optimization should succeed");
    assert_eq!(optimized.summary.elided_non_null_guards, 1);
    assert_eq!(optimized.summary.elided_type_guards, 1);
    assert_eq!(optimized.function.blocks[0].instructions.len(), 2);
    assert!(optimized.function.blocks[1].instructions.is_empty());
    assert!(matches!(
        optimized.function.blocks[1].terminator.kind,
        MirTerminatorKind::Return { value: Some(value) } if value == guarded
    ));
}

#[test]
fn optimizer_elides_constant_safe_and_cross_block_redundant_bounds_checks() {
    let dynamic_index = ValueId::new(1);
    let safe_index = ValueId::new(2);
    let length = ValueId::new(3);
    let first_check = ValueId::new(4);
    let second_check = ValueId::new(5);
    let third_check = ValueId::new(6);
    let retained_check = ValueId::new(7);
    let function = MirFunction {
        name: "redundant_bounds_checks".to_string(),
        entry: BlockId::new(0),
        environment: EnvironmentContract::default(),
        blocks: vec![
            MirBlock::new(
                BlockId::new(0),
                vec![
                    MirInstruction::new(
                        Some(dynamic_index),
                        MirInstructionKind::LoadArgument { index: 0 },
                        EffectBundle::default(),
                    ),
                    MirInstruction::new(
                        Some(safe_index),
                        MirInstructionKind::ConstantI32(2),
                        EffectBundle::default(),
                    ),
                    MirInstruction::new(
                        Some(length),
                        MirInstructionKind::ConstantI32(8),
                        EffectBundle::default(),
                    ),
                    MirInstruction::new(
                        Some(first_check),
                        MirInstructionKind::CheckBounds {
                            index: safe_index,
                            length,
                        },
                        EffectBundle::default(),
                    ),
                    MirInstruction::new(
                        Some(second_check),
                        MirInstructionKind::CheckBounds {
                            index: first_check,
                            length,
                        },
                        EffectBundle::default(),
                    ),
                ],
                MirTerminator::new(
                    MirTerminatorKind::Jump {
                        target: BlockId::new(1),
                        is_loop_backedge: false,
                    },
                    EffectBundle::default(),
                ),
            ),
            MirBlock::new(
                BlockId::new(1),
                vec![
                    MirInstruction::new(
                        Some(third_check),
                        MirInstructionKind::CheckBounds {
                            index: safe_index,
                            length,
                        },
                        EffectBundle::default(),
                    ),
                    MirInstruction::new(
                        Some(retained_check),
                        MirInstructionKind::CheckBounds {
                            index: dynamic_index,
                            length,
                        },
                        EffectBundle::default(),
                    ),
                ],
                MirTerminator::new(
                    MirTerminatorKind::Return {
                        value: Some(retained_check),
                    },
                    EffectBundle::default(),
                ),
            ),
        ],
    };

    let optimized = optimize_mir(&function).expect("optimization should succeed");
    assert_eq!(optimized.summary.elided_bounds_checks, 3);
    let retained = optimized
        .function
        .blocks
        .iter()
        .flat_map(|block| &block.instructions)
        .filter(|instruction| matches!(instruction.kind, MirInstructionKind::CheckBounds { .. }))
        .collect::<Vec<_>>();
    assert_eq!(retained.len(), 1);
    assert!(matches!(
        retained[0].kind,
        MirInstructionKind::CheckBounds { index, length: guard_length }
            if index == dynamic_index && guard_length == length
    ));
    assert!(matches!(
        optimized.function.blocks[1].terminator.kind,
        MirTerminatorKind::Return { value: Some(value) } if value == dynamic_index
    ));

    let lowered =
        lower_mir_to_lir(&optimized.function).expect("optimized bounds checks should lower");
    let retained = lowered
        .blocks
        .iter()
        .flat_map(|block| &block.instructions)
        .filter(|instruction| matches!(instruction, LirInstruction::GuardBoundsCheck { .. }))
        .collect::<Vec<_>>();
    assert_eq!(retained.len(), 1);
    assert!(matches!(
        retained[0],
        LirInstruction::GuardBoundsCheck { index, length: guard_length, .. }
            if *index == dynamic_index && *guard_length == length
    ));
}

#[test]
fn optimizer_elides_then_branch_non_null_guard_from_truthy_edge() {
    let argument = ValueId::new(1);
    let guarded = ValueId::new(2);
    let function = MirFunction {
        name: "then_edge_non_null".to_string(),
        entry: BlockId::new(0),
        environment: EnvironmentContract::default(),
        blocks: vec![
            MirBlock::new(
                BlockId::new(0),
                vec![MirInstruction::new(
                    Some(argument),
                    MirInstructionKind::LoadArgument { index: 0 },
                    EffectBundle::default(),
                )],
                MirTerminator::new(
                    MirTerminatorKind::Branch {
                        condition: argument,
                        then_target: BlockId::new(1),
                        else_target: BlockId::new(2),
                    },
                    EffectBundle::default(),
                ),
            ),
            MirBlock::new(
                BlockId::new(1),
                vec![MirInstruction::new(
                    Some(guarded),
                    MirInstructionKind::RefineValue {
                        value: argument,
                        refinement: ValueRefinement::NonNull,
                    },
                    EffectBundle::default(),
                )],
                MirTerminator::new(
                    MirTerminatorKind::Return {
                        value: Some(guarded),
                    },
                    EffectBundle::default(),
                ),
            ),
            MirBlock::new(
                BlockId::new(2),
                Vec::new(),
                MirTerminator::new(
                    MirTerminatorKind::Return {
                        value: Some(argument),
                    },
                    EffectBundle::default(),
                ),
            ),
        ],
    };

    let optimized = optimize_mir(&function).expect("optimization should succeed");
    assert_eq!(optimized.summary.elided_non_null_guards, 1);
    assert_eq!(optimized.summary.elided_type_guards, 0);
    assert!(optimized.function.blocks[1].instructions.is_empty());
    assert!(matches!(
        optimized.function.blocks[1].terminator.kind,
        MirTerminatorKind::Return { value: Some(value) } if value == argument
    ));
    assert!(matches!(
        optimized.function.blocks[0].terminator.kind,
        MirTerminatorKind::Branch {
            condition,
            then_target,
            else_target,
        } if condition == argument && then_target == BlockId::new(1) && else_target == BlockId::new(2)
    ));
}

#[test]
fn optimizer_folds_cross_block_truthy_object_branch_and_prunes_false_edge() {
    let array = ValueId::new(1);
    let function = MirFunction {
        name: "cross_block_truthy_object_branch".to_string(),
        entry: BlockId::new(0),
        environment: EnvironmentContract::default(),
        blocks: vec![
            MirBlock::new(
                BlockId::new(0),
                vec![MirInstruction::new(
                    Some(array),
                    MirInstructionKind::Allocate {
                        site: AllocationSiteId::new(93),
                        family: AllocationFamily::Array,
                    },
                    EffectBundle::default()
                        .with_allocation(AllocationBehavior::Nursery)
                        .with_safepoint(SafepointBehavior::AllocationSlowPath),
                )],
                MirTerminator::new(
                    MirTerminatorKind::Jump {
                        target: BlockId::new(1),
                        is_loop_backedge: false,
                    },
                    EffectBundle::default(),
                ),
            ),
            MirBlock::new(
                BlockId::new(1),
                Vec::new(),
                MirTerminator::new(
                    MirTerminatorKind::Branch {
                        condition: array,
                        then_target: BlockId::new(2),
                        else_target: BlockId::new(3),
                    },
                    EffectBundle::default(),
                ),
            ),
            MirBlock::new(
                BlockId::new(2),
                Vec::new(),
                MirTerminator::new(
                    MirTerminatorKind::Return { value: Some(array) },
                    EffectBundle::default(),
                ),
            ),
            MirBlock::new(
                BlockId::new(3),
                Vec::new(),
                MirTerminator::new(
                    MirTerminatorKind::Return { value: None },
                    EffectBundle::default(),
                ),
            ),
        ],
    };

    let optimized = optimize_mir(&function).expect("optimization should succeed");
    assert_eq!(optimized.summary.folded_constant_branches, 1);
    assert_eq!(optimized.summary.removed_unreachable_blocks, 1);
    assert_eq!(optimized.function.blocks.len(), 3);
    assert!(matches!(
        optimized.function.blocks[1].terminator.kind,
        MirTerminatorKind::Jump {
            target,
            is_loop_backedge: false,
        } if target == BlockId::new(2)
    ));
    assert!(
        !optimized
            .function
            .blocks
            .iter()
            .any(|block| block.id == BlockId::new(3))
    );
}

#[test]
fn optimizer_elides_merge_refinements_when_join_inputs_share_type_facts() {
    let condition = ValueId::new(1);
    let left_array = ValueId::new(2);
    let right_array = ValueId::new(3);
    let merged = ValueId::new(4);
    let redundant_array = ValueId::new(5);
    let function = MirFunction {
        name: "merge_refinement_facts".to_string(),
        entry: BlockId::new(0),
        environment: EnvironmentContract::default(),
        blocks: vec![
            MirBlock::new(
                BlockId::new(0),
                vec![MirInstruction::new(
                    Some(condition),
                    MirInstructionKind::LoadArgument { index: 0 },
                    EffectBundle::default(),
                )],
                MirTerminator::new(
                    MirTerminatorKind::Branch {
                        condition,
                        then_target: BlockId::new(1),
                        else_target: BlockId::new(2),
                    },
                    EffectBundle::default(),
                ),
            ),
            MirBlock::new(
                BlockId::new(1),
                vec![MirInstruction::new(
                    Some(left_array),
                    MirInstructionKind::Allocate {
                        site: AllocationSiteId::new(91),
                        family: AllocationFamily::Array,
                    },
                    EffectBundle::default()
                        .with_allocation(AllocationBehavior::Nursery)
                        .with_safepoint(SafepointBehavior::AllocationSlowPath),
                )],
                MirTerminator::new(
                    MirTerminatorKind::Jump {
                        target: BlockId::new(3),
                        is_loop_backedge: false,
                    },
                    EffectBundle::default(),
                ),
            ),
            MirBlock::new(
                BlockId::new(2),
                vec![MirInstruction::new(
                    Some(right_array),
                    MirInstructionKind::Allocate {
                        site: AllocationSiteId::new(92),
                        family: AllocationFamily::Array,
                    },
                    EffectBundle::default()
                        .with_allocation(AllocationBehavior::Nursery)
                        .with_safepoint(SafepointBehavior::AllocationSlowPath),
                )],
                MirTerminator::new(
                    MirTerminatorKind::Jump {
                        target: BlockId::new(3),
                        is_loop_backedge: false,
                    },
                    EffectBundle::default(),
                ),
            ),
            MirBlock::new(
                BlockId::new(3),
                vec![
                    MirInstruction::new(
                        Some(merged),
                        MirInstructionKind::MergeValue {
                            inputs: vec![
                                (BlockId::new(1), left_array),
                                (BlockId::new(2), right_array),
                            ],
                        },
                        EffectBundle::default(),
                    ),
                    MirInstruction::new(
                        Some(redundant_array),
                        MirInstructionKind::RefineValue {
                            value: merged,
                            refinement: ValueRefinement::ObjectFamily(AllocationFamily::Array),
                        },
                        EffectBundle::default(),
                    ),
                ],
                MirTerminator::new(
                    MirTerminatorKind::Return {
                        value: Some(redundant_array),
                    },
                    EffectBundle::default(),
                ),
            ),
        ],
    };

    let optimized = optimize_mir(&function).expect("optimization should succeed");
    assert_eq!(optimized.summary.elided_non_null_guards, 0);
    assert_eq!(optimized.summary.elided_type_guards, 1);
    assert_eq!(optimized.function.blocks[3].instructions.len(), 1);
    assert!(matches!(
        optimized.function.blocks[3].instructions[0].kind,
        MirInstructionKind::MergeValue { .. }
    ));
    assert!(matches!(
        optimized.function.blocks[3].terminator.kind,
        MirTerminatorKind::Return { value: Some(value) } if value == merged
    ));
}

#[test]
fn hir_refinements_lower_into_mir_and_then_explicit_lir_guards() {
    let argument = ValueId::new(1);
    let refined = ValueId::new(2);
    let hir = HirFunction {
        name: "hir_refinement".to_string(),
        entry: BlockId::new(0),
        environment: EnvironmentContract::default(),
        blocks: vec![HirBlock::new(
            BlockId::new(0),
            vec![
                HirOperation::new(
                    Some(argument),
                    HirOperationKind::LoadArgument { index: 0 },
                    EffectBundle::default(),
                ),
                HirOperation::new(
                    Some(refined),
                    HirOperationKind::RefineValue {
                        value: argument,
                        refinement: ValueRefinement::NonNull,
                    },
                    EffectBundle::default(),
                ),
            ],
            HirTerminator::new(
                HirTerminatorKind::Return {
                    value: Some(refined),
                },
                EffectBundle::default(),
            ),
        )],
    };

    let mir = lower_hir_to_mir(&hir).expect("HIR refinement should lower");
    assert!(matches!(
        mir.blocks[0].instructions[1].kind,
        MirInstructionKind::RefineValue {
            value,
            refinement: ValueRefinement::NonNull,
        } if value == argument
    ));

    let lir = lower_mir_to_lir(&mir).expect("MIR refinement should lower into an explicit guard");
    assert_eq!(lir.blocks[0].instructions.len(), 2);
    assert!(matches!(
        lir.blocks[0].instructions[0],
        LirInstruction::LoadArgument { result, index: 0 } if result == argument
    ));
    assert!(matches!(
        lir.blocks[0].instructions[1],
        LirInstruction::GuardRefinement {
            result,
            value,
            refinement: ValueRefinement::NonNull,
            ..
        } if result == refined && value == argument
    ));
    assert!(matches!(
        lir.blocks[0].terminator.kind,
        ts4::compiler::LirTerminatorKind::Return { value: Some(value) } if value == refined
    ));
}

#[test]
fn backend_neutral_refinement_guard_lowering_picks_per_refinement_slow_paths() {
    let argument = ValueId::new(1);
    let non_null = ValueId::new(2);
    let heap = ValueId::new(3);
    let typed = ValueId::new(4);
    let mir = MirFunction {
        name: "retained_refinement_guards".to_string(),
        entry: BlockId::new(0),
        environment: EnvironmentContract::default(),
        blocks: vec![MirBlock::new(
            BlockId::new(0),
            vec![
                MirInstruction::new(
                    Some(argument),
                    MirInstructionKind::LoadArgument { index: 0 },
                    EffectBundle::default(),
                ),
                MirInstruction::new(
                    Some(non_null),
                    MirInstructionKind::RefineValue {
                        value: argument,
                        refinement: ValueRefinement::NonNull,
                    },
                    EffectBundle::default(),
                ),
                MirInstruction::new(
                    Some(heap),
                    MirInstructionKind::RefineValue {
                        value: non_null,
                        refinement: ValueRefinement::HeapObject,
                    },
                    EffectBundle::default(),
                ),
                MirInstruction::new(
                    Some(typed),
                    MirInstructionKind::RefineValue {
                        value: heap,
                        refinement: ValueRefinement::ObjectFamily(AllocationFamily::Array),
                    },
                    EffectBundle::default(),
                ),
            ],
            MirTerminator::new(
                MirTerminatorKind::Return { value: Some(typed) },
                EffectBundle::default(),
            ),
        )],
    };

    let lir = lower_mir_to_lir(&mir).expect("retained refinements should lower into LIR guards");
    let lowered = lower_refinement_guards(&lir).expect("guard plans should lower");
    assert_eq!(lowered.len(), 3);
    assert_eq!(lowered[0].value, argument);
    assert_eq!(lowered[0].refinement, ValueRefinement::NonNull);
    assert_eq!(
        lowered[0].failure,
        GuardSlowPathEntrypoint::InvokeNonNullGuardSlowPath
    );
    assert_eq!(lowered[1].value, non_null);
    assert_eq!(lowered[1].refinement, ValueRefinement::HeapObject);
    assert_eq!(
        lowered[1].failure,
        GuardSlowPathEntrypoint::InvokeHeapObjectGuardSlowPath
    );
    assert_eq!(lowered[2].value, heap);
    assert_eq!(
        lowered[2].refinement,
        ValueRefinement::ObjectFamily(AllocationFamily::Array)
    );
    assert_eq!(
        lowered[2].failure,
        GuardSlowPathEntrypoint::InvokeObjectFamilyGuardSlowPath
    );
}

#[test]
fn hir_bounds_check_lowers_into_explicit_lir_guard() {
    let index = ValueId::new(1);
    let length = ValueId::new(2);
    let guarded = ValueId::new(3);
    let hir = HirFunction {
        name: "hir_bounds_check".to_string(),
        entry: BlockId::new(0),
        environment: EnvironmentContract::default(),
        blocks: vec![HirBlock::new(
            BlockId::new(0),
            vec![
                HirOperation::new(
                    Some(index),
                    HirOperationKind::LoadArgument { index: 0 },
                    EffectBundle::default(),
                ),
                HirOperation::new(
                    Some(length),
                    HirOperationKind::ConstantI32(8),
                    EffectBundle::default(),
                ),
                HirOperation::new(
                    Some(guarded),
                    HirOperationKind::CheckBounds { index, length },
                    EffectBundle::default(),
                ),
            ],
            HirTerminator::new(
                HirTerminatorKind::Return {
                    value: Some(guarded),
                },
                EffectBundle::default(),
            ),
        )],
    };

    let mir = lower_hir_to_mir(&hir).expect("HIR bounds check should lower");
    assert!(matches!(
        mir.blocks[0].instructions[2].kind,
        MirInstructionKind::CheckBounds {
            index: guard_index,
            length: guard_length,
        } if guard_index == index && guard_length == length
    ));

    let lir = lower_mir_to_lir(&mir).expect("MIR bounds check should lower");
    assert!(matches!(
        lir.blocks[0].instructions[2],
        LirInstruction::GuardBoundsCheck {
            result,
            index: guard_index,
            length: guard_length,
            ..
        } if result == guarded && guard_index == index && guard_length == length
    ));
}

#[test]
fn hir_merge_values_lower_into_mir_joins() {
    let condition = ValueId::new(1);
    let then_value = ValueId::new(2);
    let else_value = ValueId::new(3);
    let merged = ValueId::new(4);
    let hir = HirFunction {
        name: "hir_merge_value".to_string(),
        entry: BlockId::new(0),
        environment: EnvironmentContract::default(),
        blocks: vec![
            HirBlock::new(
                BlockId::new(0),
                vec![HirOperation::new(
                    Some(condition),
                    HirOperationKind::LoadArgument { index: 0 },
                    EffectBundle::default(),
                )],
                HirTerminator::new(
                    HirTerminatorKind::Branch {
                        condition,
                        then_target: BlockId::new(1),
                        else_target: BlockId::new(2),
                    },
                    EffectBundle::default(),
                ),
            ),
            HirBlock::new(
                BlockId::new(1),
                vec![HirOperation::new(
                    Some(then_value),
                    HirOperationKind::ConstantI32(1),
                    EffectBundle::default(),
                )],
                HirTerminator::new(
                    HirTerminatorKind::Jump {
                        target: BlockId::new(3),
                        is_loop_backedge: false,
                    },
                    EffectBundle::default(),
                ),
            ),
            HirBlock::new(
                BlockId::new(2),
                vec![HirOperation::new(
                    Some(else_value),
                    HirOperationKind::ConstantI32(2),
                    EffectBundle::default(),
                )],
                HirTerminator::new(
                    HirTerminatorKind::Jump {
                        target: BlockId::new(3),
                        is_loop_backedge: false,
                    },
                    EffectBundle::default(),
                ),
            ),
            HirBlock::new(
                BlockId::new(3),
                vec![HirOperation::new(
                    Some(merged),
                    HirOperationKind::MergeValue {
                        inputs: vec![(BlockId::new(1), then_value), (BlockId::new(2), else_value)],
                    },
                    EffectBundle::default(),
                )],
                HirTerminator::new(
                    HirTerminatorKind::Return {
                        value: Some(merged),
                    },
                    EffectBundle::default(),
                ),
            ),
        ],
    };

    let mir = lower_hir_to_mir(&hir).expect("HIR merge values should lower");
    assert!(matches!(
        mir.blocks[3].instructions[0].kind,
        MirInstructionKind::MergeValue { ref inputs }
            if inputs == &vec![
                (BlockId::new(1), then_value),
                (BlockId::new(2), else_value),
            ]
    ));
    assert!(matches!(
        mir.blocks[3].terminator.kind,
        MirTerminatorKind::Return { value: Some(value) } if value == merged
    ));
}

#[test]
fn backend_neutral_bounds_guard_lowering_uses_bounds_slow_path() {
    let index = ValueId::new(1);
    let length = ValueId::new(2);
    let guarded = ValueId::new(3);
    let mir = MirFunction {
        name: "retained_bounds_guard".to_string(),
        entry: BlockId::new(0),
        environment: EnvironmentContract::default(),
        blocks: vec![MirBlock::new(
            BlockId::new(0),
            vec![
                MirInstruction::new(
                    Some(index),
                    MirInstructionKind::LoadArgument { index: 0 },
                    EffectBundle::default(),
                ),
                MirInstruction::new(
                    Some(length),
                    MirInstructionKind::LoadArgument { index: 1 },
                    EffectBundle::default(),
                ),
                MirInstruction::new(
                    Some(guarded),
                    MirInstructionKind::CheckBounds { index, length },
                    EffectBundle::default(),
                ),
            ],
            MirTerminator::new(
                MirTerminatorKind::Return {
                    value: Some(guarded),
                },
                EffectBundle::default(),
            ),
        )],
    };

    let lir = lower_mir_to_lir(&mir).expect("bounds check should lower into LIR");
    let lowered = lower_bounds_check_guards(&lir).expect("bounds guard plans should lower");
    assert_eq!(lowered.len(), 1);
    assert_eq!(lowered[0].index, index);
    assert_eq!(lowered[0].length, length);
    assert_eq!(
        lowered[0].failure,
        GuardSlowPathEntrypoint::InvokeBoundsCheckGuardSlowPath
    );
}

#[test]
fn optimizer_inlines_small_direct_managed_calls_and_preserves_poll_density() {
    let argument = ValueId::new(1);
    let call_result = ValueId::new(2);
    let multiplier = ValueId::new(3);
    let final_value = ValueId::new(4);
    let callee_argument = ValueId::new(10);
    let one = ValueId::new(11);
    let sum = ValueId::new(12);

    let caller = MirFunction {
        name: "inline_caller".to_string(),
        entry: BlockId::new(0),
        environment: EnvironmentContract::default(),
        blocks: vec![MirBlock::new(
            BlockId::new(0),
            vec![
                MirInstruction::new(
                    Some(argument),
                    MirInstructionKind::ConstantI32(4),
                    EffectBundle::default(),
                ),
                MirInstruction::new(
                    Some(call_result),
                    MirInstructionKind::Call {
                        target: CallTarget::ManagedFunction(7),
                        abi: CallAbi::Managed,
                        args: vec![argument],
                        host_wait: None,
                    },
                    EffectBundle::default().with_safepoint(SafepointBehavior::Call),
                ),
                MirInstruction::new(
                    Some(multiplier),
                    MirInstructionKind::ConstantI32(2),
                    EffectBundle::default(),
                ),
                MirInstruction::new(
                    Some(final_value),
                    MirInstructionKind::BinaryI32 {
                        op: I32BinaryOp::Mul,
                        lhs: call_result,
                        rhs: multiplier,
                    },
                    EffectBundle::default(),
                ),
            ],
            MirTerminator::new(
                MirTerminatorKind::Return {
                    value: Some(final_value),
                },
                EffectBundle::default(),
            ),
        )],
    };

    let callee = MirFunction {
        name: "inline_callee".to_string(),
        entry: BlockId::new(0),
        environment: EnvironmentContract::default(),
        blocks: vec![MirBlock::new(
            BlockId::new(0),
            vec![
                MirInstruction::new(
                    Some(callee_argument),
                    MirInstructionKind::LoadArgument { index: 0 },
                    EffectBundle::default(),
                ),
                MirInstruction::new(
                    Some(one),
                    MirInstructionKind::ConstantI32(1),
                    EffectBundle::default(),
                ),
                MirInstruction::new(
                    Some(sum),
                    MirInstructionKind::BinaryI32 {
                        op: I32BinaryOp::Add,
                        lhs: callee_argument,
                        rhs: one,
                    },
                    EffectBundle::default(),
                ),
            ],
            MirTerminator::new(
                MirTerminatorKind::Return { value: Some(sum) },
                EffectBundle::default(),
            ),
        )],
    };

    let optimized = optimize_mir_with_managed_inlining(
        &caller,
        &BTreeMap::from([(7, callee)]),
        MirInliningConfig::default(),
    )
    .expect("managed inlining should succeed");

    assert_eq!(optimized.summary.inline_candidates_considered, 1);
    assert_eq!(optimized.summary.inlined_direct_managed_calls, 1);
    assert_eq!(optimized.summary.inserted_inline_polls, 1);
    assert!(optimized.summary.folded_binary_i32 >= 2);
    assert!(
        optimized.function.blocks[0]
            .instructions
            .iter()
            .all(|instruction| !matches!(instruction.kind, MirInstructionKind::Call { .. }))
    );
    assert!(
        optimized.function.blocks[0]
            .instructions
            .iter()
            .any(|instruction| matches!(instruction.kind, MirInstructionKind::ConstantI32(10)))
    );

    let lowered =
        lower_mir_to_lir(&optimized.function).expect("optimized inline result should still lower");
    assert!(
        lowered.blocks[0]
            .instructions
            .iter()
            .any(|instruction| matches!(
                instruction,
                LirInstruction::Safepoint(safepoint)
                    if safepoint.kind == SafepointBehavior::ExplicitPoll
            ))
    );
}

#[test]
fn optimizer_summary_counts_mixed_inline_accept_and_reject_sites() {
    let argument = ValueId::new(1);
    let inlined_result = ValueId::new(2);
    let rejected_result = ValueId::new(3);
    let final_value = ValueId::new(4);
    let inline_callee_argument = ValueId::new(10);
    let one = ValueId::new(11);
    let inline_sum = ValueId::new(12);
    let environment = ValueId::new(20);
    let rejected_argument = ValueId::new(21);

    let caller = MirFunction {
        name: "mixed_inline_summary_caller".to_string(),
        entry: BlockId::new(0),
        environment: EnvironmentContract::default(),
        blocks: vec![MirBlock::new(
            BlockId::new(0),
            vec![
                MirInstruction::new(
                    Some(argument),
                    MirInstructionKind::ConstantI32(4),
                    EffectBundle::default(),
                ),
                MirInstruction::new(
                    Some(inlined_result),
                    MirInstructionKind::Call {
                        target: CallTarget::ManagedFunction(40),
                        abi: CallAbi::Managed,
                        args: vec![argument],
                        host_wait: None,
                    },
                    EffectBundle::default().with_safepoint(SafepointBehavior::Call),
                ),
                MirInstruction::new(
                    Some(rejected_result),
                    MirInstructionKind::Call {
                        target: CallTarget::ManagedFunction(41),
                        abi: CallAbi::Managed,
                        args: vec![argument],
                        host_wait: None,
                    },
                    EffectBundle::default().with_safepoint(SafepointBehavior::Call),
                ),
                MirInstruction::new(
                    Some(final_value),
                    MirInstructionKind::BinaryI32 {
                        op: I32BinaryOp::Add,
                        lhs: inlined_result,
                        rhs: rejected_result,
                    },
                    EffectBundle::default(),
                ),
            ],
            MirTerminator::new(
                MirTerminatorKind::Return {
                    value: Some(final_value),
                },
                EffectBundle::default(),
            ),
        )],
    };

    let inline_callee = MirFunction {
        name: "mixed_inline_summary_inline_callee".to_string(),
        entry: BlockId::new(0),
        environment: EnvironmentContract::default(),
        blocks: vec![MirBlock::new(
            BlockId::new(0),
            vec![
                MirInstruction::new(
                    Some(inline_callee_argument),
                    MirInstructionKind::LoadArgument { index: 0 },
                    EffectBundle::default(),
                ),
                MirInstruction::new(
                    Some(one),
                    MirInstructionKind::ConstantI32(1),
                    EffectBundle::default(),
                ),
                MirInstruction::new(
                    Some(inline_sum),
                    MirInstructionKind::BinaryI32 {
                        op: I32BinaryOp::Add,
                        lhs: inline_callee_argument,
                        rhs: one,
                    },
                    EffectBundle::default(),
                ),
            ],
            MirTerminator::new(
                MirTerminatorKind::Return {
                    value: Some(inline_sum),
                },
                EffectBundle::default(),
            ),
        )],
    };

    let rejected_callee = MirFunction {
        name: "mixed_inline_summary_env_callee".to_string(),
        entry: BlockId::new(0),
        environment: EnvironmentContract {
            lexical_shape_id: Some(44),
            direct_eval_visible: true,
            cross_vthread_shared: false,
            lifted_slots: vec![],
        },
        blocks: vec![MirBlock::new(
            BlockId::new(0),
            vec![
                MirInstruction::new(
                    Some(environment),
                    MirInstructionKind::MaterializeEnvironment { shape_id: 44 },
                    EffectBundle::default(),
                ),
                MirInstruction::new(
                    Some(rejected_argument),
                    MirInstructionKind::LoadArgument { index: 0 },
                    EffectBundle::default(),
                ),
            ],
            MirTerminator::new(
                MirTerminatorKind::Return {
                    value: Some(rejected_argument),
                },
                EffectBundle::default(),
            ),
        )],
    };

    let optimized = optimize_mir_with_managed_inlining(
        &caller,
        &BTreeMap::from([(40, inline_callee), (41, rejected_callee)]),
        MirInliningConfig::default(),
    )
    .expect("optimizer should accumulate summary counts across mixed inline outcomes");

    assert_eq!(optimized.summary.inline_candidates_considered, 2);
    assert_eq!(optimized.summary.inlined_direct_managed_calls, 1);
    assert_eq!(optimized.summary.skipped_inline_environment, 1);
    assert_eq!(optimized.summary.inserted_inline_polls, 1);
    assert!(
        optimized.function.blocks[0]
            .instructions
            .iter()
            .all(|instruction| !matches!(
                instruction.kind,
                MirInstructionKind::Call {
                    target: CallTarget::ManagedFunction(40),
                    abi: CallAbi::Managed,
                    ..
                }
            ))
    );
    assert!(
        optimized.function.blocks[0]
            .instructions
            .iter()
            .any(|instruction| matches!(
                instruction.kind,
                MirInstructionKind::Call {
                    target: CallTarget::ManagedFunction(41),
                    abi: CallAbi::Managed,
                    ..
                }
            ))
    );
}

#[test]
fn optimizer_preserves_debug_call_frames_when_inlining() {
    let argument = ValueId::new(1);
    let call_result = ValueId::new(2);
    let callee_argument = ValueId::new(10);
    let one = ValueId::new(11);
    let sum = ValueId::new(12);
    let call_debug = debug_site("debug_inline_caller", 6101, 20, 9);
    let inline_frame = InlineCallFrame::new(call_debug.frame.clone(), call_debug.location);

    let caller = MirFunction {
        name: "debug_inline_caller".to_string(),
        entry: BlockId::new(0),
        environment: EnvironmentContract::default(),
        blocks: vec![MirBlock::new(
            BlockId::new(0),
            vec![
                MirInstruction::new(
                    Some(argument),
                    MirInstructionKind::LoadArgument { index: 0 },
                    EffectBundle::default(),
                )
                .with_debug_site(debug_site("debug_inline_caller", 6101, 19, 5)),
                MirInstruction::new(
                    Some(call_result),
                    MirInstructionKind::Call {
                        target: CallTarget::ManagedFunction(71),
                        abi: CallAbi::Managed,
                        args: vec![argument],
                        host_wait: None,
                    },
                    EffectBundle::default().with_safepoint(SafepointBehavior::Call),
                )
                .with_debug_site(call_debug.clone()),
            ],
            MirTerminator::new(
                MirTerminatorKind::Return {
                    value: Some(call_result),
                },
                EffectBundle::default(),
            )
            .with_debug_site(debug_site("debug_inline_caller", 6101, 21, 3)),
        )],
    };

    let callee = MirFunction {
        name: "debug_inline_callee".to_string(),
        entry: BlockId::new(0),
        environment: EnvironmentContract::default(),
        blocks: vec![MirBlock::new(
            BlockId::new(0),
            vec![
                MirInstruction::new(
                    Some(callee_argument),
                    MirInstructionKind::LoadArgument { index: 0 },
                    EffectBundle::default(),
                )
                .with_debug_site(debug_site("debug_inline_callee", 6202, 4, 3)),
                MirInstruction::new(
                    Some(one),
                    MirInstructionKind::ConstantI32(1),
                    EffectBundle::default(),
                )
                .with_debug_site(debug_site("debug_inline_callee", 6202, 5, 7)),
                MirInstruction::new(
                    Some(sum),
                    MirInstructionKind::BinaryI32 {
                        op: I32BinaryOp::Add,
                        lhs: callee_argument,
                        rhs: one,
                    },
                    EffectBundle::default(),
                )
                .with_debug_site(debug_site("debug_inline_callee", 6202, 6, 11)),
            ],
            MirTerminator::new(
                MirTerminatorKind::Return { value: Some(sum) },
                EffectBundle::default(),
            )
            .with_debug_site(debug_site("debug_inline_callee", 6202, 7, 3)),
        )],
    };

    let optimized = optimize_mir_with_managed_inlining(
        &caller,
        &BTreeMap::from([(71, callee)]),
        MirInliningConfig::default(),
    )
    .expect("optimizer should preserve debug call frames while inlining");

    let instructions = &optimized.function.blocks[0].instructions;
    let poll = instructions
        .iter()
        .find(|instruction| instruction.effects.safepoint == SafepointBehavior::ExplicitPoll)
        .expect("inlining should preserve poll density with an explicit poll");
    assert_eq!(poll.debug_site, Some(call_debug.clone()));

    let inlined_constant = instructions
        .iter()
        .find(|instruction| matches!(instruction.kind, MirInstructionKind::ConstantI32(1)))
        .expect("callee constant should remain after inlining");
    assert_eq!(
        inlined_constant.debug_site,
        Some(debug_site("debug_inline_callee", 6202, 5, 7).with_inline_frame(inline_frame.clone()))
    );

    let inlined_sum = instructions
        .iter()
        .find(|instruction| matches!(instruction.kind, MirInstructionKind::BinaryI32 { .. }))
        .expect("callee arithmetic should remain after inlining");
    assert_eq!(
        inlined_sum.debug_site,
        Some(debug_site("debug_inline_callee", 6202, 6, 11).with_inline_frame(inline_frame))
    );
    assert!(
        instructions
            .iter()
            .all(|instruction| !matches!(instruction.kind, MirInstructionKind::Call { .. }))
    );
}

#[test]
fn derives_inline_debug_records_from_inlined_mir_debug_sites() {
    let argument = ValueId::new(1);
    let call_result = ValueId::new(2);
    let callee_argument = ValueId::new(10);
    let one = ValueId::new(11);
    let sum = ValueId::new(12);
    let call_debug = debug_site("debug_inline_caller", 6301, 30, 5);
    let inline_frame = InlineCallFrame::new(call_debug.frame.clone(), call_debug.location);

    let caller = MirFunction {
        name: "debug_inline_caller".to_string(),
        entry: BlockId::new(0),
        environment: EnvironmentContract::default(),
        blocks: vec![MirBlock::new(
            BlockId::new(0),
            vec![
                MirInstruction::new(
                    Some(argument),
                    MirInstructionKind::LoadArgument { index: 0 },
                    EffectBundle::default(),
                ),
                MirInstruction::new(
                    Some(call_result),
                    MirInstructionKind::Call {
                        target: CallTarget::ManagedFunction(71),
                        abi: CallAbi::Managed,
                        args: vec![argument],
                        host_wait: None,
                    },
                    EffectBundle::default().with_safepoint(SafepointBehavior::Call),
                )
                .with_debug_site(call_debug.clone()),
            ],
            MirTerminator::new(
                MirTerminatorKind::Return {
                    value: Some(call_result),
                },
                EffectBundle::default(),
            ),
        )],
    };

    let callee = MirFunction {
        name: "debug_inline_callee".to_string(),
        entry: BlockId::new(0),
        environment: EnvironmentContract::default(),
        blocks: vec![MirBlock::new(
            BlockId::new(0),
            vec![
                MirInstruction::new(
                    Some(callee_argument),
                    MirInstructionKind::LoadArgument { index: 0 },
                    EffectBundle::default(),
                )
                .with_debug_site(debug_site("debug_inline_callee", 6202, 4, 3)),
                MirInstruction::new(
                    Some(one),
                    MirInstructionKind::ConstantI32(1),
                    EffectBundle::default(),
                )
                .with_debug_site(debug_site("debug_inline_callee", 6202, 5, 7)),
                MirInstruction::new(
                    Some(sum),
                    MirInstructionKind::BinaryI32 {
                        op: I32BinaryOp::Add,
                        lhs: callee_argument,
                        rhs: one,
                    },
                    EffectBundle::default(),
                )
                .with_debug_site(debug_site("debug_inline_callee", 6202, 6, 11)),
            ],
            MirTerminator::new(
                MirTerminatorKind::Return { value: Some(sum) },
                EffectBundle::default(),
            )
            .with_debug_site(debug_site("debug_inline_callee", 6202, 7, 3)),
        )],
    };

    let optimized = optimize_mir_with_managed_inlining(
        &caller,
        &BTreeMap::from([(71, callee)]),
        MirInliningConfig::default(),
    )
    .expect("optimizer should inline the callee");

    let block = &optimized.function.blocks[0];
    let poll_index = block
        .instructions
        .iter()
        .position(|instruction| instruction.effects.safepoint == SafepointBehavior::ExplicitPoll)
        .expect("inlined call should leave behind an explicit poll");
    let constant_index = block
        .instructions
        .iter()
        .position(|instruction| matches!(instruction.kind, MirInstructionKind::ConstantI32(1)))
        .expect("inlined constant should survive");
    let add_index = block
        .instructions
        .iter()
        .position(|instruction| matches!(instruction.kind, MirInstructionKind::BinaryI32 { .. }))
        .expect("inlined add should survive");

    let caller_seed = debug_record(
        7101,
        6301,
        0,
        "tests/debug_inline_caller.ts",
        "debug_inline_caller",
        30,
    );
    let callee_seed = debug_record(
        7102,
        6202,
        0,
        "tests/debug_inline_callee.ts",
        "debug_inline_callee",
        4,
    );
    let derived = derive_debug_record_from_mir(
        &optimized.function,
        &caller_seed,
        &[caller_seed.clone(), callee_seed],
        &[
            DebugOriginCodeOffset::new(LoweringOrigin::instruction(BlockId::new(0), poll_index), 0),
            DebugOriginCodeOffset::new(
                LoweringOrigin::instruction(BlockId::new(0), constant_index),
                4,
            ),
            DebugOriginCodeOffset::new(LoweringOrigin::instruction(BlockId::new(0), add_index), 8),
        ],
    )
    .expect("inline debug record lowering should succeed");

    assert_eq!(derived.locations.len(), 3);
    assert_eq!(derived.locations[0], CodeDebugLocation::new(0, 30, 5));
    assert_eq!(
        derived.locations[1]
            .frame
            .as_ref()
            .map(|frame| frame.function_name.as_str()),
        Some("debug_inline_callee")
    );
    assert_eq!(
        derived.locations[1]
            .frame
            .as_ref()
            .and_then(|frame| frame.debug_record_id),
        Some(6202)
    );
    assert_eq!(
        derived.locations[1]
            .frame
            .as_ref()
            .map(|frame| frame.source_name.as_str()),
        Some("tests/debug_inline_callee.ts")
    );
    assert_eq!(
        derived.locations[1]
            .inline_frames
            .first()
            .map(|frame| frame.frame.function_name.as_str()),
        Some("debug_inline_caller")
    );
    assert_eq!(
        derived.locations[1]
            .inline_frames
            .first()
            .map(|frame| (frame.line, frame.column)),
        Some((30, 5))
    );
    assert_eq!(
        derived.locations[2]
            .inline_frames
            .first()
            .and_then(|frame| frame.frame.function_id),
        Some(7101)
    );
    assert_eq!(
        block.instructions[constant_index].debug_site,
        Some(debug_site("debug_inline_callee", 6202, 5, 7).with_inline_frame(inline_frame.clone()))
    );
    assert_eq!(
        block.instructions[add_index].debug_site,
        Some(debug_site("debug_inline_callee", 6202, 6, 11).with_inline_frame(inline_frame))
    );
}

#[test]
fn optimizer_preserves_debug_call_frames_in_branching_inline_splices() {
    let argument = ValueId::new(1);
    let call_result = ValueId::new(2);
    let callee_argument = ValueId::new(10);
    let call_debug = debug_site("debug_branch_caller", 6301, 30, 5);
    let inline_frame = InlineCallFrame::new(call_debug.frame.clone(), call_debug.location);

    let caller = MirFunction {
        name: "debug_branch_caller".to_string(),
        entry: BlockId::new(0),
        environment: EnvironmentContract::default(),
        blocks: vec![MirBlock::new(
            BlockId::new(0),
            vec![
                MirInstruction::new(
                    Some(argument),
                    MirInstructionKind::LoadArgument { index: 0 },
                    EffectBundle::default(),
                ),
                MirInstruction::new(
                    Some(call_result),
                    MirInstructionKind::Call {
                        target: CallTarget::ManagedFunction(72),
                        abi: CallAbi::Managed,
                        args: vec![argument],
                        host_wait: None,
                    },
                    EffectBundle::default().with_safepoint(SafepointBehavior::Call),
                )
                .with_debug_site(call_debug.clone()),
            ],
            MirTerminator::new(
                MirTerminatorKind::Return {
                    value: Some(call_result),
                },
                EffectBundle::default(),
            ),
        )],
    };

    let callee = MirFunction {
        name: "debug_branch_callee".to_string(),
        entry: BlockId::new(0),
        environment: EnvironmentContract::default(),
        blocks: vec![
            MirBlock::new(
                BlockId::new(0),
                vec![
                    MirInstruction::new(
                        Some(callee_argument),
                        MirInstructionKind::LoadArgument { index: 0 },
                        EffectBundle::default(),
                    )
                    .with_debug_site(debug_site(
                        "debug_branch_callee",
                        6402,
                        6,
                        9,
                    )),
                ],
                MirTerminator::new(
                    MirTerminatorKind::Branch {
                        condition: callee_argument,
                        then_target: BlockId::new(1),
                        else_target: BlockId::new(2),
                    },
                    EffectBundle::default(),
                )
                .with_debug_site(debug_site("debug_branch_callee", 6402, 7, 3)),
            ),
            MirBlock::new(
                BlockId::new(1),
                Vec::new(),
                MirTerminator::new(
                    MirTerminatorKind::Return {
                        value: Some(callee_argument),
                    },
                    EffectBundle::default(),
                )
                .with_debug_site(debug_site("debug_branch_callee", 6402, 8, 5)),
            ),
            MirBlock::new(
                BlockId::new(2),
                Vec::new(),
                MirTerminator::new(
                    MirTerminatorKind::Return {
                        value: Some(callee_argument),
                    },
                    EffectBundle::default(),
                )
                .with_debug_site(debug_site("debug_branch_callee", 6402, 10, 5)),
            ),
        ],
    };

    let optimized = optimize_mir_with_managed_inlining(
        &caller,
        &BTreeMap::from([(72, callee)]),
        MirInliningConfig::default(),
    )
    .expect("optimizer should preserve debug sites in branching inline splices");

    let caller_entry = &optimized.function.blocks[0];
    let splice_entry = match caller_entry.terminator.kind {
        MirTerminatorKind::Jump {
            target,
            is_loop_backedge: false,
        } => target,
        ref other => panic!("expected splice jump terminator, got {other:?}"),
    };
    assert_eq!(caller_entry.terminator.debug_site, Some(call_debug.clone()));

    let branch_block = optimized
        .function
        .blocks
        .iter()
        .find(|block| block.id == splice_entry)
        .expect("optimizer should keep the cloned inline entry block");
    assert_eq!(
        branch_block.terminator.debug_site,
        Some(debug_site("debug_branch_callee", 6402, 7, 3).with_inline_frame(inline_frame))
    );
}

#[test]
fn optimizer_rejects_environment_visible_callees_for_inlining() {
    let argument = ValueId::new(0);
    let call_result = ValueId::new(1);
    let environment = ValueId::new(10);
    let callee_argument = ValueId::new(11);

    let caller = MirFunction {
        name: "env_inline_caller".to_string(),
        entry: BlockId::new(0),
        environment: EnvironmentContract::default(),
        blocks: vec![MirBlock::new(
            BlockId::new(0),
            vec![
                MirInstruction::new(
                    Some(argument),
                    MirInstructionKind::ConstantI32(7),
                    EffectBundle::default(),
                ),
                MirInstruction::new(
                    Some(call_result),
                    MirInstructionKind::Call {
                        target: CallTarget::ManagedFunction(8),
                        abi: CallAbi::Managed,
                        args: vec![argument],
                        host_wait: None,
                    },
                    EffectBundle::default().with_safepoint(SafepointBehavior::Call),
                ),
            ],
            MirTerminator::new(
                MirTerminatorKind::Return {
                    value: Some(call_result),
                },
                EffectBundle::default(),
            ),
        )],
    };

    let callee = MirFunction {
        name: "env_inline_callee".to_string(),
        entry: BlockId::new(0),
        environment: EnvironmentContract {
            lexical_shape_id: Some(44),
            direct_eval_visible: true,
            cross_vthread_shared: false,
            lifted_slots: vec![],
        },
        blocks: vec![MirBlock::new(
            BlockId::new(0),
            vec![
                MirInstruction::new(
                    Some(environment),
                    MirInstructionKind::MaterializeEnvironment { shape_id: 44 },
                    EffectBundle::default(),
                ),
                MirInstruction::new(
                    Some(callee_argument),
                    MirInstructionKind::LoadArgument { index: 0 },
                    EffectBundle::default(),
                ),
            ],
            MirTerminator::new(
                MirTerminatorKind::Return {
                    value: Some(callee_argument),
                },
                EffectBundle::default(),
            ),
        )],
    };

    let optimized = optimize_mir_with_managed_inlining(
        &caller,
        &BTreeMap::from([(8, callee)]),
        MirInliningConfig::default(),
    )
    .expect("optimizer should reject environmentful callee without failing");

    assert_eq!(optimized.summary.inline_candidates_considered, 1);
    assert_eq!(optimized.summary.inlined_direct_managed_calls, 0);
    assert_eq!(optimized.summary.skipped_inline_environment, 1);
    assert!(
        optimized.function.blocks[0]
            .instructions
            .iter()
            .any(|instruction| matches!(
                instruction.kind,
                MirInstructionKind::Call {
                    target: CallTarget::ManagedFunction(8),
                    abi: CallAbi::Managed,
                    ..
                }
            ))
    );
}

#[test]
fn optimizer_inlines_linear_multi_block_callees() {
    let argument = ValueId::new(1);
    let call_result = ValueId::new(2);
    let final_value = ValueId::new(3);
    let callee_argument = ValueId::new(10);
    let first_increment = ValueId::new(11);
    let second_increment = ValueId::new(12);
    let mid_sum = ValueId::new(13);
    let final_sum = ValueId::new(14);

    let caller = MirFunction {
        name: "linear_cfg_inline_caller".to_string(),
        entry: BlockId::new(0),
        environment: EnvironmentContract::default(),
        blocks: vec![MirBlock::new(
            BlockId::new(0),
            vec![
                MirInstruction::new(
                    Some(argument),
                    MirInstructionKind::ConstantI32(4),
                    EffectBundle::default(),
                ),
                MirInstruction::new(
                    Some(call_result),
                    MirInstructionKind::Call {
                        target: CallTarget::ManagedFunction(9),
                        abi: CallAbi::Managed,
                        args: vec![argument],
                        host_wait: None,
                    },
                    EffectBundle::default().with_safepoint(SafepointBehavior::Call),
                ),
                MirInstruction::new(
                    Some(final_value),
                    MirInstructionKind::BinaryI32 {
                        op: I32BinaryOp::Mul,
                        lhs: call_result,
                        rhs: argument,
                    },
                    EffectBundle::default(),
                ),
            ],
            MirTerminator::new(
                MirTerminatorKind::Return {
                    value: Some(final_value),
                },
                EffectBundle::default(),
            ),
        )],
    };

    let callee = MirFunction {
        name: "linear_cfg_inline_callee".to_string(),
        entry: BlockId::new(0),
        environment: EnvironmentContract::default(),
        blocks: vec![
            MirBlock::new(
                BlockId::new(0),
                vec![
                    MirInstruction::new(
                        Some(callee_argument),
                        MirInstructionKind::LoadArgument { index: 0 },
                        EffectBundle::default(),
                    ),
                    MirInstruction::new(
                        Some(first_increment),
                        MirInstructionKind::ConstantI32(1),
                        EffectBundle::default(),
                    ),
                    MirInstruction::new(
                        Some(mid_sum),
                        MirInstructionKind::BinaryI32 {
                            op: I32BinaryOp::Add,
                            lhs: callee_argument,
                            rhs: first_increment,
                        },
                        EffectBundle::default(),
                    ),
                ],
                MirTerminator::new(
                    MirTerminatorKind::Jump {
                        target: BlockId::new(1),
                        is_loop_backedge: false,
                    },
                    EffectBundle::default(),
                ),
            ),
            MirBlock::new(
                BlockId::new(1),
                vec![
                    MirInstruction::new(
                        Some(second_increment),
                        MirInstructionKind::ConstantI32(2),
                        EffectBundle::default(),
                    ),
                    MirInstruction::new(
                        Some(final_sum),
                        MirInstructionKind::BinaryI32 {
                            op: I32BinaryOp::Add,
                            lhs: mid_sum,
                            rhs: second_increment,
                        },
                        EffectBundle::default(),
                    ),
                ],
                MirTerminator::new(
                    MirTerminatorKind::Return {
                        value: Some(final_sum),
                    },
                    EffectBundle::default(),
                ),
            ),
        ],
    };

    let optimized = optimize_mir_with_managed_inlining(
        &caller,
        &BTreeMap::from([(9, callee)]),
        MirInliningConfig::default(),
    )
    .expect("optimizer should inline linear multi-block callee");

    assert_eq!(optimized.summary.inline_candidates_considered, 1);
    assert_eq!(optimized.summary.inlined_direct_managed_calls, 1);
    assert_eq!(optimized.summary.inserted_inline_polls, 1);
    assert!(optimized.summary.folded_binary_i32 >= 3);
    assert!(
        optimized.function.blocks[0]
            .instructions
            .iter()
            .all(|instruction| !matches!(instruction.kind, MirInstructionKind::Call { .. }))
    );
    assert!(
        optimized.function.blocks[0]
            .instructions
            .iter()
            .any(|instruction| matches!(instruction.kind, MirInstructionKind::ConstantI32(28)))
    );

    let lowered =
        lower_mir_to_lir(&optimized.function).expect("optimized linear inline result should lower");
    assert!(
        lowered.blocks[0]
            .instructions
            .iter()
            .any(|instruction| matches!(
                instruction,
                LirInstruction::Safepoint(safepoint)
                    if safepoint.kind == SafepointBehavior::ExplicitPoll
            ))
    );
}

#[test]
fn optimizer_inlines_join_free_branching_callees_with_local_continuations() {
    let argument = ValueId::new(1);
    let call_result = ValueId::new(2);
    let extra = ValueId::new(3);
    let final_value = ValueId::new(4);
    let callee_argument = ValueId::new(10);
    let then_increment = ValueId::new(12);
    let else_increment = ValueId::new(13);
    let then_value = ValueId::new(14);
    let else_value = ValueId::new(15);

    let caller = MirFunction {
        name: "branch_inline_caller".to_string(),
        entry: BlockId::new(0),
        environment: EnvironmentContract::default(),
        blocks: vec![MirBlock::new(
            BlockId::new(0),
            vec![
                MirInstruction::new(
                    Some(argument),
                    MirInstructionKind::ConstantI32(10),
                    EffectBundle::default(),
                ),
                MirInstruction::new(
                    Some(call_result),
                    MirInstructionKind::Call {
                        target: CallTarget::ManagedFunction(10),
                        abi: CallAbi::Managed,
                        args: vec![argument],
                        host_wait: None,
                    },
                    EffectBundle::default().with_safepoint(SafepointBehavior::Call),
                ),
                MirInstruction::new(
                    Some(extra),
                    MirInstructionKind::ConstantI32(5),
                    EffectBundle::default(),
                ),
                MirInstruction::new(
                    Some(final_value),
                    MirInstructionKind::BinaryI32 {
                        op: I32BinaryOp::Add,
                        lhs: call_result,
                        rhs: extra,
                    },
                    EffectBundle::default(),
                ),
            ],
            MirTerminator::new(
                MirTerminatorKind::Return {
                    value: Some(final_value),
                },
                EffectBundle::default(),
            ),
        )],
    };

    let callee = MirFunction {
        name: "branch_inline_callee".to_string(),
        entry: BlockId::new(0),
        environment: EnvironmentContract::default(),
        blocks: vec![
            MirBlock::new(
                BlockId::new(0),
                vec![MirInstruction::new(
                    Some(callee_argument),
                    MirInstructionKind::LoadArgument { index: 0 },
                    EffectBundle::default(),
                )],
                MirTerminator::new(
                    MirTerminatorKind::Branch {
                        condition: callee_argument,
                        then_target: BlockId::new(1),
                        else_target: BlockId::new(2),
                    },
                    EffectBundle::default(),
                ),
            ),
            MirBlock::new(
                BlockId::new(1),
                vec![
                    MirInstruction::new(
                        Some(then_increment),
                        MirInstructionKind::ConstantI32(1),
                        EffectBundle::default(),
                    ),
                    MirInstruction::new(
                        Some(then_value),
                        MirInstructionKind::BinaryI32 {
                            op: I32BinaryOp::Add,
                            lhs: callee_argument,
                            rhs: then_increment,
                        },
                        EffectBundle::default(),
                    ),
                ],
                MirTerminator::new(
                    MirTerminatorKind::Return {
                        value: Some(then_value),
                    },
                    EffectBundle::default(),
                ),
            ),
            MirBlock::new(
                BlockId::new(2),
                vec![
                    MirInstruction::new(
                        Some(else_increment),
                        MirInstructionKind::ConstantI32(2),
                        EffectBundle::default(),
                    ),
                    MirInstruction::new(
                        Some(else_value),
                        MirInstructionKind::BinaryI32 {
                            op: I32BinaryOp::Add,
                            lhs: callee_argument,
                            rhs: else_increment,
                        },
                        EffectBundle::default(),
                    ),
                ],
                MirTerminator::new(
                    MirTerminatorKind::Return {
                        value: Some(else_value),
                    },
                    EffectBundle::default(),
                ),
            ),
        ],
    };

    let optimized = optimize_mir_with_managed_inlining(
        &caller,
        &BTreeMap::from([(10, callee)]),
        MirInliningConfig::default(),
    )
    .expect("optimizer should inline branching callee with local continuations");

    assert_eq!(optimized.summary.inline_candidates_considered, 1);
    assert_eq!(optimized.summary.inlined_direct_managed_calls, 1);
    assert_eq!(optimized.summary.inserted_inline_polls, 1);
    assert!(
        optimized
            .function
            .blocks
            .iter()
            .any(|block| matches!(block.terminator.kind, MirTerminatorKind::Branch { .. }))
    );
    assert!(
        optimized
            .function
            .blocks
            .iter()
            .flat_map(|block| &block.instructions)
            .all(|instruction| !matches!(instruction.kind, MirInstructionKind::Call { .. }))
    );

    let lowered = lower_mir_to_lir(&optimized.function)
        .expect("optimized branching inline result should still lower");
    assert!(
        lowered
            .blocks
            .iter()
            .flat_map(|block| &block.instructions)
            .any(|instruction| matches!(
                instruction,
                LirInstruction::Safepoint(safepoint)
                    if safepoint.kind == SafepointBehavior::ExplicitPoll
            ))
    );
}

#[test]
fn optimizer_inlines_acyclic_branch_join_callees_by_cloning_join_tails() {
    let argument = ValueId::new(0);
    let call_result = ValueId::new(1);
    let extra = ValueId::new(2);
    let final_value = ValueId::new(3);
    let condition = ValueId::new(10);
    let join_offset = ValueId::new(11);
    let joined_value = ValueId::new(12);

    let caller = MirFunction {
        name: "join_inline_caller".to_string(),
        entry: BlockId::new(0),
        environment: EnvironmentContract::default(),
        blocks: vec![MirBlock::new(
            BlockId::new(0),
            vec![
                MirInstruction::new(
                    Some(argument),
                    MirInstructionKind::LoadArgument { index: 0 },
                    EffectBundle::default(),
                ),
                MirInstruction::new(
                    Some(call_result),
                    MirInstructionKind::Call {
                        target: CallTarget::ManagedFunction(11),
                        abi: CallAbi::Managed,
                        args: vec![argument],
                        host_wait: None,
                    },
                    EffectBundle::default().with_safepoint(SafepointBehavior::Call),
                ),
                MirInstruction::new(
                    Some(extra),
                    MirInstructionKind::ConstantI32(5),
                    EffectBundle::default(),
                ),
                MirInstruction::new(
                    Some(final_value),
                    MirInstructionKind::BinaryI32 {
                        op: I32BinaryOp::Add,
                        lhs: call_result,
                        rhs: extra,
                    },
                    EffectBundle::default(),
                ),
            ],
            MirTerminator::new(
                MirTerminatorKind::Return {
                    value: Some(final_value),
                },
                EffectBundle::default(),
            ),
        )],
    };

    let callee = MirFunction {
        name: "join_inline_callee".to_string(),
        entry: BlockId::new(0),
        environment: EnvironmentContract::default(),
        blocks: vec![
            MirBlock::new(
                BlockId::new(0),
                vec![MirInstruction::new(
                    Some(condition),
                    MirInstructionKind::LoadArgument { index: 0 },
                    EffectBundle::default(),
                )],
                MirTerminator::new(
                    MirTerminatorKind::Branch {
                        condition,
                        then_target: BlockId::new(1),
                        else_target: BlockId::new(2),
                    },
                    EffectBundle::default(),
                ),
            ),
            MirBlock::new(
                BlockId::new(1),
                Vec::new(),
                MirTerminator::new(
                    MirTerminatorKind::Jump {
                        target: BlockId::new(3),
                        is_loop_backedge: false,
                    },
                    EffectBundle::default(),
                ),
            ),
            MirBlock::new(
                BlockId::new(2),
                Vec::new(),
                MirTerminator::new(
                    MirTerminatorKind::Jump {
                        target: BlockId::new(3),
                        is_loop_backedge: false,
                    },
                    EffectBundle::default(),
                ),
            ),
            MirBlock::new(
                BlockId::new(3),
                vec![
                    MirInstruction::new(
                        Some(join_offset),
                        MirInstructionKind::ConstantI32(7),
                        EffectBundle::default(),
                    ),
                    MirInstruction::new(
                        Some(joined_value),
                        MirInstructionKind::BinaryI32 {
                            op: I32BinaryOp::Add,
                            lhs: condition,
                            rhs: join_offset,
                        },
                        EffectBundle::default(),
                    ),
                ],
                MirTerminator::new(
                    MirTerminatorKind::Return {
                        value: Some(joined_value),
                    },
                    EffectBundle::default(),
                ),
            ),
        ],
    };

    let optimized = optimize_mir_with_managed_inlining(
        &caller,
        &BTreeMap::from([(11, callee)]),
        MirInliningConfig::default(),
    )
    .expect("optimizer should inline acyclic joined callee by cloning the shared tail");

    assert_eq!(optimized.summary.inline_candidates_considered, 1);
    assert_eq!(optimized.summary.inlined_direct_managed_calls, 1);
    assert_eq!(optimized.summary.inserted_inline_polls, 1);
    assert_eq!(
        optimized
            .function
            .blocks
            .iter()
            .flat_map(|block| &block.instructions)
            .filter(|instruction| matches!(instruction.kind, MirInstructionKind::ConstantI32(7)))
            .count(),
        2
    );
    assert!(
        optimized
            .function
            .blocks
            .iter()
            .flat_map(|block| &block.instructions)
            .all(|instruction| !matches!(instruction.kind, MirInstructionKind::Call { .. }))
    );

    let lowered = lower_mir_to_lir(&optimized.function)
        .expect("optimized joined-inline result should still lower");
    assert!(
        lowered
            .blocks
            .iter()
            .flat_map(|block| &block.instructions)
            .any(|instruction| matches!(
                instruction,
                LirInstruction::Safepoint(safepoint)
                    if safepoint.kind == SafepointBehavior::ExplicitPoll
            ))
    );
}

#[test]
fn optimizer_rejects_branch_join_callees_requiring_value_merges_for_inlining() {
    let argument = ValueId::new(0);
    let call_result = ValueId::new(1);
    let condition = ValueId::new(10);
    let then_value = ValueId::new(11);
    let else_value = ValueId::new(12);

    let caller = MirFunction {
        name: "join_merge_inline_caller".to_string(),
        entry: BlockId::new(0),
        environment: EnvironmentContract::default(),
        blocks: vec![MirBlock::new(
            BlockId::new(0),
            vec![
                MirInstruction::new(
                    Some(argument),
                    MirInstructionKind::LoadArgument { index: 0 },
                    EffectBundle::default(),
                ),
                MirInstruction::new(
                    Some(call_result),
                    MirInstructionKind::Call {
                        target: CallTarget::ManagedFunction(12),
                        abi: CallAbi::Managed,
                        args: vec![argument],
                        host_wait: None,
                    },
                    EffectBundle::default().with_safepoint(SafepointBehavior::Call),
                ),
            ],
            MirTerminator::new(
                MirTerminatorKind::Return {
                    value: Some(call_result),
                },
                EffectBundle::default(),
            ),
        )],
    };

    let callee = MirFunction {
        name: "join_merge_inline_callee".to_string(),
        entry: BlockId::new(0),
        environment: EnvironmentContract::default(),
        blocks: vec![
            MirBlock::new(
                BlockId::new(0),
                vec![MirInstruction::new(
                    Some(condition),
                    MirInstructionKind::LoadArgument { index: 0 },
                    EffectBundle::default(),
                )],
                MirTerminator::new(
                    MirTerminatorKind::Branch {
                        condition,
                        then_target: BlockId::new(1),
                        else_target: BlockId::new(2),
                    },
                    EffectBundle::default(),
                ),
            ),
            MirBlock::new(
                BlockId::new(1),
                vec![MirInstruction::new(
                    Some(then_value),
                    MirInstructionKind::ConstantI32(3),
                    EffectBundle::default(),
                )],
                MirTerminator::new(
                    MirTerminatorKind::Jump {
                        target: BlockId::new(3),
                        is_loop_backedge: false,
                    },
                    EffectBundle::default(),
                ),
            ),
            MirBlock::new(
                BlockId::new(2),
                vec![MirInstruction::new(
                    Some(else_value),
                    MirInstructionKind::ConstantI32(4),
                    EffectBundle::default(),
                )],
                MirTerminator::new(
                    MirTerminatorKind::Jump {
                        target: BlockId::new(3),
                        is_loop_backedge: false,
                    },
                    EffectBundle::default(),
                ),
            ),
            MirBlock::new(
                BlockId::new(3),
                Vec::new(),
                MirTerminator::new(
                    MirTerminatorKind::Return {
                        value: Some(then_value),
                    },
                    EffectBundle::default(),
                ),
            ),
        ],
    };

    let optimized = optimize_mir_with_managed_inlining(
        &caller,
        &BTreeMap::from([(12, callee)]),
        MirInliningConfig::default(),
    )
    .expect("optimizer should reject joined branching callee when the join needs merged values");

    assert_eq!(optimized.summary.inline_candidates_considered, 1);
    assert_eq!(optimized.summary.inlined_direct_managed_calls, 0);
    assert_eq!(optimized.summary.skipped_inline_control_flow, 1);
    assert!(
        optimized.function.blocks[0]
            .instructions
            .iter()
            .any(|instruction| matches!(
                instruction.kind,
                MirInstructionKind::Call {
                    target: CallTarget::ManagedFunction(12),
                    abi: CallAbi::Managed,
                    ..
                }
            ))
    );
}

#[test]
fn optimizer_inlines_branch_join_callees_with_explicit_value_merges() {
    let argument = ValueId::new(0);
    let call_result = ValueId::new(1);
    let condition = ValueId::new(10);
    let then_value = ValueId::new(11);
    let else_value = ValueId::new(12);
    let merged_value = ValueId::new(13);

    let caller = MirFunction {
        name: "join_merge_inline_caller".to_string(),
        entry: BlockId::new(0),
        environment: EnvironmentContract::default(),
        blocks: vec![MirBlock::new(
            BlockId::new(0),
            vec![
                MirInstruction::new(
                    Some(argument),
                    MirInstructionKind::LoadArgument { index: 0 },
                    EffectBundle::default(),
                ),
                MirInstruction::new(
                    Some(call_result),
                    MirInstructionKind::Call {
                        target: CallTarget::ManagedFunction(13),
                        abi: CallAbi::Managed,
                        args: vec![argument],
                        host_wait: None,
                    },
                    EffectBundle::default().with_safepoint(SafepointBehavior::Call),
                ),
            ],
            MirTerminator::new(
                MirTerminatorKind::Return {
                    value: Some(call_result),
                },
                EffectBundle::default(),
            ),
        )],
    };

    let callee = MirFunction {
        name: "join_merge_inline_callee".to_string(),
        entry: BlockId::new(0),
        environment: EnvironmentContract::default(),
        blocks: vec![
            MirBlock::new(
                BlockId::new(0),
                vec![MirInstruction::new(
                    Some(condition),
                    MirInstructionKind::LoadArgument { index: 0 },
                    EffectBundle::default(),
                )],
                MirTerminator::new(
                    MirTerminatorKind::Branch {
                        condition,
                        then_target: BlockId::new(1),
                        else_target: BlockId::new(2),
                    },
                    EffectBundle::default(),
                ),
            ),
            MirBlock::new(
                BlockId::new(1),
                vec![MirInstruction::new(
                    Some(then_value),
                    MirInstructionKind::ConstantI32(3),
                    EffectBundle::default(),
                )],
                MirTerminator::new(
                    MirTerminatorKind::Jump {
                        target: BlockId::new(3),
                        is_loop_backedge: false,
                    },
                    EffectBundle::default(),
                ),
            ),
            MirBlock::new(
                BlockId::new(2),
                vec![MirInstruction::new(
                    Some(else_value),
                    MirInstructionKind::ConstantI32(4),
                    EffectBundle::default(),
                )],
                MirTerminator::new(
                    MirTerminatorKind::Jump {
                        target: BlockId::new(3),
                        is_loop_backedge: false,
                    },
                    EffectBundle::default(),
                ),
            ),
            MirBlock::new(
                BlockId::new(3),
                vec![MirInstruction::new(
                    Some(merged_value),
                    MirInstructionKind::MergeValue {
                        inputs: vec![(BlockId::new(1), then_value), (BlockId::new(2), else_value)],
                    },
                    EffectBundle::default(),
                )],
                MirTerminator::new(
                    MirTerminatorKind::Return {
                        value: Some(merged_value),
                    },
                    EffectBundle::default(),
                ),
            ),
        ],
    };

    let optimized = optimize_mir_with_managed_inlining(
        &caller,
        &BTreeMap::from([(13, callee)]),
        MirInliningConfig::default(),
    )
    .expect("optimizer should inline joined callee with explicit merge values");

    assert_eq!(optimized.summary.inline_candidates_considered, 1);
    assert_eq!(optimized.summary.inlined_direct_managed_calls, 1);
    assert_eq!(optimized.summary.inserted_inline_polls, 1);
    assert!(
        optimized
            .function
            .blocks
            .iter()
            .flat_map(|block| &block.instructions)
            .all(|instruction| !matches!(instruction.kind, MirInstructionKind::Call { .. }))
    );
    assert!(
        optimized
            .function
            .blocks
            .iter()
            .flat_map(|block| &block.instructions)
            .all(|instruction| !matches!(instruction.kind, MirInstructionKind::MergeValue { .. }))
    );

    let lowered = lower_mir_to_lir(&optimized.function)
        .expect("optimized joined-inline merge result should still lower");
    assert!(
        lowered
            .blocks
            .iter()
            .flat_map(|block| &block.instructions)
            .any(|instruction| matches!(
                instruction,
                LirInstruction::Safepoint(safepoint)
                    if safepoint.kind == SafepointBehavior::ExplicitPoll
            ))
    );
}

#[test]
fn optimizer_rejects_branching_inline_when_result_escapes_block() {
    let argument = ValueId::new(0);
    let call_result = ValueId::new(1);
    let extra = ValueId::new(2);
    let final_value = ValueId::new(3);
    let condition = ValueId::new(10);
    let then_value = ValueId::new(11);
    let else_value = ValueId::new(12);

    let caller = MirFunction {
        name: "escaping_branch_inline_caller".to_string(),
        entry: BlockId::new(0),
        environment: EnvironmentContract::default(),
        blocks: vec![
            MirBlock::new(
                BlockId::new(0),
                vec![
                    MirInstruction::new(
                        Some(argument),
                        MirInstructionKind::ConstantI32(1),
                        EffectBundle::default(),
                    ),
                    MirInstruction::new(
                        Some(call_result),
                        MirInstructionKind::Call {
                            target: CallTarget::ManagedFunction(12),
                            abi: CallAbi::Managed,
                            args: vec![argument],
                            host_wait: None,
                        },
                        EffectBundle::default().with_safepoint(SafepointBehavior::Call),
                    ),
                ],
                MirTerminator::new(
                    MirTerminatorKind::Jump {
                        target: BlockId::new(1),
                        is_loop_backedge: false,
                    },
                    EffectBundle::default(),
                ),
            ),
            MirBlock::new(
                BlockId::new(1),
                vec![
                    MirInstruction::new(
                        Some(extra),
                        MirInstructionKind::ConstantI32(1),
                        EffectBundle::default(),
                    ),
                    MirInstruction::new(
                        Some(final_value),
                        MirInstructionKind::BinaryI32 {
                            op: I32BinaryOp::Add,
                            lhs: call_result,
                            rhs: extra,
                        },
                        EffectBundle::default(),
                    ),
                ],
                MirTerminator::new(
                    MirTerminatorKind::Return {
                        value: Some(final_value),
                    },
                    EffectBundle::default(),
                ),
            ),
        ],
    };

    let callee = MirFunction {
        name: "escaping_branch_inline_callee".to_string(),
        entry: BlockId::new(0),
        environment: EnvironmentContract::default(),
        blocks: vec![
            MirBlock::new(
                BlockId::new(0),
                vec![MirInstruction::new(
                    Some(condition),
                    MirInstructionKind::LoadArgument { index: 0 },
                    EffectBundle::default(),
                )],
                MirTerminator::new(
                    MirTerminatorKind::Branch {
                        condition,
                        then_target: BlockId::new(1),
                        else_target: BlockId::new(2),
                    },
                    EffectBundle::default(),
                ),
            ),
            MirBlock::new(
                BlockId::new(1),
                vec![MirInstruction::new(
                    Some(then_value),
                    MirInstructionKind::ConstantI32(3),
                    EffectBundle::default(),
                )],
                MirTerminator::new(
                    MirTerminatorKind::Return {
                        value: Some(then_value),
                    },
                    EffectBundle::default(),
                ),
            ),
            MirBlock::new(
                BlockId::new(2),
                vec![MirInstruction::new(
                    Some(else_value),
                    MirInstructionKind::ConstantI32(4),
                    EffectBundle::default(),
                )],
                MirTerminator::new(
                    MirTerminatorKind::Return {
                        value: Some(else_value),
                    },
                    EffectBundle::default(),
                ),
            ),
        ],
    };

    let optimized = optimize_mir_with_managed_inlining(
        &caller,
        &BTreeMap::from([(12, callee)]),
        MirInliningConfig::default(),
    )
    .expect("optimizer should reject branching inline when values escape the caller block");

    assert_eq!(optimized.summary.inline_candidates_considered, 1);
    assert_eq!(optimized.summary.inlined_direct_managed_calls, 0);
    assert_eq!(optimized.summary.skipped_inline_control_flow, 1);
    assert!(
        optimized.function.blocks[0]
            .instructions
            .iter()
            .any(|instruction| matches!(
                instruction.kind,
                MirInstructionKind::Call {
                    target: CallTarget::ManagedFunction(12),
                    abi: CallAbi::Managed,
                    ..
                }
            ))
    );
}

#[test]
fn optimizer_reuses_callee_safepoints_without_inserting_extra_inline_poll() {
    let call_result = ValueId::new(1);
    let allocation = ValueId::new(10);

    let caller = MirFunction {
        name: "alloc_inline_caller".to_string(),
        entry: BlockId::new(0),
        environment: EnvironmentContract::default(),
        blocks: vec![MirBlock::new(
            BlockId::new(0),
            vec![MirInstruction::new(
                Some(call_result),
                MirInstructionKind::Call {
                    target: CallTarget::ManagedFunction(10),
                    abi: CallAbi::Managed,
                    args: vec![],
                    host_wait: None,
                },
                EffectBundle::default().with_safepoint(SafepointBehavior::Call),
            )],
            MirTerminator::new(
                MirTerminatorKind::Return {
                    value: Some(call_result),
                },
                EffectBundle::default(),
            ),
        )],
    };

    let callee = MirFunction {
        name: "alloc_inline_callee".to_string(),
        entry: BlockId::new(0),
        environment: EnvironmentContract::default(),
        blocks: vec![MirBlock::new(
            BlockId::new(0),
            vec![MirInstruction::new(
                Some(allocation),
                MirInstructionKind::Allocate {
                    site: AllocationSiteId::new(99),
                    family: AllocationFamily::Object,
                },
                EffectBundle::default()
                    .with_allocation(AllocationBehavior::Nursery)
                    .with_safepoint(SafepointBehavior::AllocationSlowPath),
            )],
            MirTerminator::new(
                MirTerminatorKind::Return {
                    value: Some(allocation),
                },
                EffectBundle::default(),
            ),
        )],
    };

    let optimized = optimize_mir_with_managed_inlining(
        &caller,
        &BTreeMap::from([(10, callee)]),
        MirInliningConfig::default(),
    )
    .expect("allocator callee should inline");

    assert_eq!(optimized.summary.inlined_direct_managed_calls, 1);
    assert_eq!(optimized.summary.inserted_inline_polls, 0);

    let lowered =
        lower_mir_to_lir(&optimized.function).expect("allocation inline result should lower");
    assert!(
        lowered.blocks[0]
            .instructions
            .iter()
            .any(|instruction| matches!(
                instruction,
                LirInstruction::Safepoint(safepoint)
                    if safepoint.kind == SafepointBehavior::AllocationSlowPath
            ))
    );
    assert!(
        lowered.blocks[0]
            .instructions
            .iter()
            .all(|instruction| !matches!(
                instruction,
                LirInstruction::Safepoint(safepoint)
                    if safepoint.kind == SafepointBehavior::ExplicitPoll
            ))
    );
}

#[test]
fn optimizer_inlines_internal_unwind_paths_and_clones_return_continuations() {
    let argument = ValueId::new(1);
    let call_result = ValueId::new(2);
    let multiplier = ValueId::new(3);
    let final_value = ValueId::new(4);
    let callee_argument = ValueId::new(10);
    let helper_result = ValueId::new(11);
    let success_value = ValueId::new(12);
    let fallback_value = ValueId::new(13);

    let caller = MirFunction {
        name: "unwind_inline_caller".to_string(),
        entry: BlockId::new(0),
        environment: EnvironmentContract::default(),
        blocks: vec![MirBlock::new(
            BlockId::new(0),
            vec![
                MirInstruction::new(
                    Some(argument),
                    MirInstructionKind::ConstantI32(7),
                    EffectBundle::default(),
                ),
                MirInstruction::new(
                    Some(call_result),
                    MirInstructionKind::Call {
                        target: CallTarget::ManagedFunction(14),
                        abi: CallAbi::Managed,
                        args: vec![argument],
                        host_wait: None,
                    },
                    EffectBundle::default().with_safepoint(SafepointBehavior::Call),
                ),
                MirInstruction::new(
                    Some(multiplier),
                    MirInstructionKind::ConstantI32(2),
                    EffectBundle::default(),
                ),
                MirInstruction::new(
                    Some(final_value),
                    MirInstructionKind::BinaryI32 {
                        op: I32BinaryOp::Mul,
                        lhs: call_result,
                        rhs: multiplier,
                    },
                    EffectBundle::default(),
                ),
            ],
            MirTerminator::new(
                MirTerminatorKind::Return {
                    value: Some(final_value),
                },
                EffectBundle::default(),
            ),
        )],
    };

    let callee = MirFunction {
        name: "unwind_inline_callee".to_string(),
        entry: BlockId::new(0),
        environment: EnvironmentContract::default(),
        blocks: vec![
            MirBlock::new(
                BlockId::new(0),
                vec![
                    MirInstruction::new(
                        Some(callee_argument),
                        MirInstructionKind::LoadArgument { index: 0 },
                        EffectBundle::default(),
                    ),
                    MirInstruction::new(
                        Some(helper_result),
                        MirInstructionKind::Call {
                            target: CallTarget::RuntimeHelper(RuntimeHelperId::new(41)),
                            abi: CallAbi::RuntimeSafepoint,
                            args: vec![callee_argument],
                            host_wait: None,
                        },
                        EffectBundle::default()
                            .with_exception(ExceptionBehavior::MayThrow {
                                unwind: BlockId::new(1),
                            })
                            .with_safepoint(SafepointBehavior::Call),
                    ),
                    MirInstruction::new(
                        Some(success_value),
                        MirInstructionKind::BinaryI32 {
                            op: I32BinaryOp::Add,
                            lhs: helper_result,
                            rhs: callee_argument,
                        },
                        EffectBundle::default(),
                    ),
                ],
                MirTerminator::new(
                    MirTerminatorKind::Return {
                        value: Some(success_value),
                    },
                    EffectBundle::default(),
                ),
            ),
            MirBlock::new(
                BlockId::new(1),
                vec![MirInstruction::new(
                    Some(fallback_value),
                    MirInstructionKind::ConstantI32(9),
                    EffectBundle::default(),
                )],
                MirTerminator::new(
                    MirTerminatorKind::Return {
                        value: Some(fallback_value),
                    },
                    EffectBundle::default(),
                ),
            ),
        ],
    };

    let optimized = optimize_mir_with_managed_inlining(
        &caller,
        &BTreeMap::from([(14, callee)]),
        MirInliningConfig::default(),
    )
    .expect("optimizer should inline internal unwind continuations");

    assert_eq!(optimized.summary.inline_candidates_considered, 1);
    assert_eq!(optimized.summary.inlined_direct_managed_calls, 1);
    assert_eq!(optimized.summary.inserted_inline_polls, 0);
    assert!(
        optimized
            .function
            .blocks
            .iter()
            .flat_map(|block| &block.instructions)
            .all(|instruction| !matches!(
                instruction.kind,
                MirInstructionKind::Call {
                    target: CallTarget::ManagedFunction(14),
                    abi: CallAbi::Managed,
                    ..
                }
            ))
    );
    assert_eq!(
        optimized
            .function
            .blocks
            .iter()
            .flat_map(|block| &block.instructions)
            .filter(|instruction| matches!(instruction.kind, MirInstructionKind::ConstantI32(2)))
            .count(),
        2,
        "the caller continuation should be cloned for both return paths",
    );

    let unwind_targets = optimized
        .function
        .blocks
        .iter()
        .flat_map(|block| &block.instructions)
        .filter_map(|instruction| match instruction.kind {
            MirInstructionKind::Call {
                target: CallTarget::RuntimeHelper(helper_id),
                abi: CallAbi::RuntimeSafepoint,
                ..
            } if helper_id.raw() == 41 => instruction.effects.exception.unwind_target(),
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(unwind_targets.len(), 1);
    assert!(
        optimized
            .function
            .blocks
            .iter()
            .any(|block| block.id == unwind_targets[0]),
        "the cloned unwind continuation should become a real block target",
    );

    let lowered =
        lower_mir_to_lir(&optimized.function).expect("unwind-aware inline result should lower");
    assert!(
        lowered
            .blocks
            .iter()
            .flat_map(|block| &block.instructions)
            .any(|instruction| matches!(
                instruction,
                LirInstruction::Call(call)
                    if matches!(call.target, CallTarget::RuntimeHelper(helper_id) if helper_id.raw() == 41)
                        && call.exception.unwind_target().is_some()
            ))
    );
}

#[test]
fn optimizer_rejects_unwind_paths_that_escape_with_throw() {
    let argument = ValueId::new(1);
    let call_result = ValueId::new(2);
    let callee_argument = ValueId::new(10);
    let helper_result = ValueId::new(11);

    let caller = MirFunction {
        name: "escaping_unwind_inline_caller".to_string(),
        entry: BlockId::new(0),
        environment: EnvironmentContract::default(),
        blocks: vec![MirBlock::new(
            BlockId::new(0),
            vec![
                MirInstruction::new(
                    Some(argument),
                    MirInstructionKind::ConstantI32(5),
                    EffectBundle::default(),
                ),
                MirInstruction::new(
                    Some(call_result),
                    MirInstructionKind::Call {
                        target: CallTarget::ManagedFunction(15),
                        abi: CallAbi::Managed,
                        args: vec![argument],
                        host_wait: None,
                    },
                    EffectBundle::default().with_safepoint(SafepointBehavior::Call),
                ),
            ],
            MirTerminator::new(
                MirTerminatorKind::Return {
                    value: Some(call_result),
                },
                EffectBundle::default(),
            ),
        )],
    };

    let callee = MirFunction {
        name: "escaping_unwind_inline_callee".to_string(),
        entry: BlockId::new(0),
        environment: EnvironmentContract::default(),
        blocks: vec![
            MirBlock::new(
                BlockId::new(0),
                vec![
                    MirInstruction::new(
                        Some(callee_argument),
                        MirInstructionKind::LoadArgument { index: 0 },
                        EffectBundle::default(),
                    ),
                    MirInstruction::new(
                        Some(helper_result),
                        MirInstructionKind::Call {
                            target: CallTarget::RuntimeHelper(RuntimeHelperId::new(42)),
                            abi: CallAbi::RuntimeSafepoint,
                            args: vec![callee_argument],
                            host_wait: None,
                        },
                        EffectBundle::default()
                            .with_exception(ExceptionBehavior::MayThrow {
                                unwind: BlockId::new(1),
                            })
                            .with_safepoint(SafepointBehavior::Call),
                    ),
                ],
                MirTerminator::new(
                    MirTerminatorKind::Return {
                        value: Some(helper_result),
                    },
                    EffectBundle::default(),
                ),
            ),
            MirBlock::new(
                BlockId::new(1),
                Vec::new(),
                MirTerminator::new(
                    MirTerminatorKind::Throw {
                        value: callee_argument,
                    },
                    EffectBundle::default(),
                ),
            ),
        ],
    };

    let optimized = optimize_mir_with_managed_inlining(
        &caller,
        &BTreeMap::from([(15, callee)]),
        MirInliningConfig::default(),
    )
    .expect("optimizer should reject escaping unwind paths without failing");

    assert_eq!(optimized.summary.inline_candidates_considered, 1);
    assert_eq!(optimized.summary.inlined_direct_managed_calls, 0);
    assert_eq!(optimized.summary.skipped_inline_control_flow, 1);
    assert!(
        optimized.function.blocks[0]
            .instructions
            .iter()
            .any(|instruction| matches!(
                instruction.kind,
                MirInstructionKind::Call {
                    target: CallTarget::ManagedFunction(15),
                    abi: CallAbi::Managed,
                    ..
                }
            ))
    );
}

#[test]
fn optimizer_inlines_throwing_callees_when_caller_has_landing_pad() {
    let argument = ValueId::new(1);
    let call_result = ValueId::new(2);
    let multiplier = ValueId::new(3);
    let final_value = ValueId::new(4);
    let fallback_value = ValueId::new(5);
    let callee_argument = ValueId::new(10);
    let helper_result = ValueId::new(11);
    let success_value = ValueId::new(12);

    let caller = MirFunction {
        name: "landing_pad_inline_caller".to_string(),
        entry: BlockId::new(0),
        environment: EnvironmentContract::default(),
        blocks: vec![
            MirBlock::new(
                BlockId::new(0),
                vec![
                    MirInstruction::new(
                        Some(argument),
                        MirInstructionKind::ConstantI32(7),
                        EffectBundle::default(),
                    ),
                    MirInstruction::new(
                        Some(call_result),
                        MirInstructionKind::Call {
                            target: CallTarget::ManagedFunction(16),
                            abi: CallAbi::Managed,
                            args: vec![argument],
                            host_wait: None,
                        },
                        EffectBundle::default()
                            .with_exception(ExceptionBehavior::MayThrow {
                                unwind: BlockId::new(1),
                            })
                            .with_safepoint(SafepointBehavior::Call),
                    ),
                    MirInstruction::new(
                        Some(multiplier),
                        MirInstructionKind::ConstantI32(2),
                        EffectBundle::default(),
                    ),
                    MirInstruction::new(
                        Some(final_value),
                        MirInstructionKind::BinaryI32 {
                            op: I32BinaryOp::Mul,
                            lhs: call_result,
                            rhs: multiplier,
                        },
                        EffectBundle::default(),
                    ),
                ],
                MirTerminator::new(
                    MirTerminatorKind::Return {
                        value: Some(final_value),
                    },
                    EffectBundle::default(),
                ),
            ),
            MirBlock::new(
                BlockId::new(1),
                vec![MirInstruction::new(
                    Some(fallback_value),
                    MirInstructionKind::ConstantI32(9),
                    EffectBundle::default(),
                )],
                MirTerminator::new(
                    MirTerminatorKind::Return {
                        value: Some(fallback_value),
                    },
                    EffectBundle::default(),
                ),
            ),
        ],
    };

    let callee = MirFunction {
        name: "landing_pad_inline_callee".to_string(),
        entry: BlockId::new(0),
        environment: EnvironmentContract::default(),
        blocks: vec![
            MirBlock::new(
                BlockId::new(0),
                vec![
                    MirInstruction::new(
                        Some(callee_argument),
                        MirInstructionKind::LoadArgument { index: 0 },
                        EffectBundle::default(),
                    ),
                    MirInstruction::new(
                        Some(helper_result),
                        MirInstructionKind::Call {
                            target: CallTarget::RuntimeHelper(RuntimeHelperId::new(43)),
                            abi: CallAbi::RuntimeSafepoint,
                            args: vec![callee_argument],
                            host_wait: None,
                        },
                        EffectBundle::default()
                            .with_exception(ExceptionBehavior::MayThrow {
                                unwind: BlockId::new(1),
                            })
                            .with_safepoint(SafepointBehavior::Call),
                    ),
                    MirInstruction::new(
                        Some(success_value),
                        MirInstructionKind::BinaryI32 {
                            op: I32BinaryOp::Add,
                            lhs: helper_result,
                            rhs: callee_argument,
                        },
                        EffectBundle::default(),
                    ),
                ],
                MirTerminator::new(
                    MirTerminatorKind::Return {
                        value: Some(success_value),
                    },
                    EffectBundle::default(),
                ),
            ),
            MirBlock::new(
                BlockId::new(1),
                Vec::new(),
                MirTerminator::new(
                    MirTerminatorKind::Throw {
                        value: callee_argument,
                    },
                    EffectBundle::default(),
                ),
            ),
        ],
    };

    let optimized = optimize_mir_with_managed_inlining(
        &caller,
        &BTreeMap::from([(16, callee)]),
        MirInliningConfig::default(),
    )
    .expect("optimizer should inline throwing callee once the caller provides a landing pad");

    assert_eq!(optimized.summary.inline_candidates_considered, 1);
    assert_eq!(optimized.summary.inlined_direct_managed_calls, 1);
    assert_eq!(optimized.summary.inserted_inline_polls, 0);
    assert!(
        optimized
            .function
            .blocks
            .iter()
            .flat_map(|block| &block.instructions)
            .all(|instruction| !matches!(
                instruction.kind,
                MirInstructionKind::Call {
                    target: CallTarget::ManagedFunction(16),
                    abi: CallAbi::Managed,
                    ..
                }
            ))
    );
    assert!(
        optimized
            .function
            .blocks
            .iter()
            .all(|block| !matches!(block.terminator.kind, MirTerminatorKind::Throw { .. })),
        "the caller landing pad should absorb the inlined callee throw path",
    );
    assert!(
        optimized
            .function
            .blocks
            .iter()
            .all(|block| block.id != BlockId::new(1)),
        "the original landing-pad block should be pruned once cloned continuations take over",
    );
    assert_eq!(
        optimized
            .function
            .blocks
            .iter()
            .flat_map(|block| &block.instructions)
            .filter(|instruction| matches!(instruction.kind, MirInstructionKind::ConstantI32(9)))
            .count(),
        1,
        "the landing-pad continuation should be cloned exactly once for the single throw path",
    );

    let helper_unwind_targets = optimized
        .function
        .blocks
        .iter()
        .flat_map(|block| &block.instructions)
        .filter_map(|instruction| match instruction.kind {
            MirInstructionKind::Call {
                target: CallTarget::RuntimeHelper(helper_id),
                abi: CallAbi::RuntimeSafepoint,
                ..
            } if helper_id.raw() == 43 => instruction.effects.exception.unwind_target(),
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(helper_unwind_targets.len(), 1);
    assert!(
        optimized
            .function
            .blocks
            .iter()
            .any(|block| block.id == helper_unwind_targets[0]),
        "the helper unwind edge should target a cloned landing-pad path",
    );

    let lowered = lower_mir_to_lir(&optimized.function)
        .expect("caller-landing-pad inline result should lower");
    assert!(
        lowered
            .blocks
            .iter()
            .flat_map(|block| &block.instructions)
            .any(|instruction| matches!(
                instruction,
                LirInstruction::Call(call)
                    if matches!(call.target, CallTarget::RuntimeHelper(helper_id) if helper_id.raw() == 43)
                        && call.exception.unwind_target().is_some()
            ))
    );
}

#[test]
fn lowering_rejects_residual_merge_values() {
    let condition = ValueId::new(1);
    let then_value = ValueId::new(2);
    let else_value = ValueId::new(3);
    let merged = ValueId::new(4);

    let function = MirFunction {
        name: "residual_merge".to_string(),
        entry: BlockId::new(0),
        environment: EnvironmentContract::default(),
        blocks: vec![
            MirBlock::new(
                BlockId::new(0),
                vec![MirInstruction::new(
                    Some(condition),
                    MirInstructionKind::LoadArgument { index: 0 },
                    EffectBundle::default(),
                )],
                MirTerminator::new(
                    MirTerminatorKind::Branch {
                        condition,
                        then_target: BlockId::new(1),
                        else_target: BlockId::new(2),
                    },
                    EffectBundle::default(),
                ),
            ),
            MirBlock::new(
                BlockId::new(1),
                vec![MirInstruction::new(
                    Some(then_value),
                    MirInstructionKind::ConstantI32(3),
                    EffectBundle::default(),
                )],
                MirTerminator::new(
                    MirTerminatorKind::Jump {
                        target: BlockId::new(3),
                        is_loop_backedge: false,
                    },
                    EffectBundle::default(),
                ),
            ),
            MirBlock::new(
                BlockId::new(2),
                vec![MirInstruction::new(
                    Some(else_value),
                    MirInstructionKind::ConstantI32(4),
                    EffectBundle::default(),
                )],
                MirTerminator::new(
                    MirTerminatorKind::Jump {
                        target: BlockId::new(3),
                        is_loop_backedge: false,
                    },
                    EffectBundle::default(),
                ),
            ),
            MirBlock::new(
                BlockId::new(3),
                vec![MirInstruction::new(
                    Some(merged),
                    MirInstructionKind::MergeValue {
                        inputs: vec![(BlockId::new(1), then_value), (BlockId::new(2), else_value)],
                    },
                    EffectBundle::default(),
                )],
                MirTerminator::new(
                    MirTerminatorKind::Return {
                        value: Some(merged),
                    },
                    EffectBundle::default(),
                ),
            ),
        ],
    };

    let error =
        lower_mir_to_lir(&function).expect_err("residual merge values should not lower to LIR yet");
    assert!(
        error
            .to_string()
            .contains("merge values must be eliminated before LIR lowering")
    );
}

fn generator_yield_hir() -> HirFunction {
    let realm = ValueId::new(1);
    let receiver = ValueId::new(2);
    let yielded = ValueId::new(3);
    let generator = ValueId::new(4);

    HirFunction {
        name: "yield_once".to_string(),
        entry: BlockId::new(0),
        environment: EnvironmentContract {
            lexical_shape_id: Some(91),
            direct_eval_visible: false,
            cross_vthread_shared: false,
            lifted_slots: vec![],
        },
        blocks: vec![HirBlock::new(
            BlockId::new(0),
            vec![
                HirOperation::new(
                    Some(realm),
                    HirOperationKind::LoadArgument { index: 0 },
                    EffectBundle::default(),
                ),
                HirOperation::new(
                    Some(receiver),
                    HirOperationKind::LoadArgument { index: 1 },
                    EffectBundle::default(),
                ),
                HirOperation::new(
                    Some(yielded),
                    HirOperationKind::LoadArgument { index: 2 },
                    EffectBundle::default(),
                ),
                HirOperation::new(
                    Some(generator),
                    HirOperationKind::CreateGeneratorObject {
                        site: AllocationSiteId::new(40),
                        metadata: CallableMetadataId::new(62),
                        environment: ClosureEnvironmentSource::Current,
                        realm,
                        receiver,
                        initial_resume_point: 0,
                    },
                    EffectBundle::default()
                        .with_allocation(AllocationBehavior::Nursery)
                        .with_safepoint(SafepointBehavior::AllocationSlowPath),
                ),
                HirOperation::new(
                    None,
                    HirOperationKind::Yield {
                        generator,
                        value: yielded,
                        resume_point: 1,
                    },
                    EffectBundle::default()
                        .with_allocation(AllocationBehavior::Nursery)
                        .with_safepoint(SafepointBehavior::Call),
                ),
            ],
            HirTerminator::new(
                HirTerminatorKind::Return {
                    value: Some(generator),
                },
                EffectBundle::default(),
            ),
        )],
    }
}

fn generator_resume_split_body() -> MirFunction {
    let generator = ValueId::new(1);
    let yielded = ValueId::new(2);
    let increment = ValueId::new(3);
    let result = ValueId::new(4);

    MirFunction {
        name: "generator_resume_body".to_string(),
        entry: BlockId::new(0),
        environment: EnvironmentContract::default(),
        blocks: vec![
            MirBlock::new(
                BlockId::new(0),
                vec![
                    MirInstruction::new(
                        Some(generator),
                        MirInstructionKind::LoadArgument { index: 0 },
                        EffectBundle::default(),
                    ),
                    MirInstruction::new(
                        Some(yielded),
                        MirInstructionKind::LoadLocation {
                            base: generator,
                            location: MemoryLocation::Field(FieldId::new(0)),
                        },
                        EffectBundle::default(),
                    ),
                    MirInstruction::new(
                        Some(increment),
                        MirInstructionKind::ConstantI32(1),
                        EffectBundle::default(),
                    ),
                    MirInstruction::new(
                        None,
                        MirInstructionKind::Yield {
                            generator,
                            value: yielded,
                            resume_point: 1,
                        },
                        EffectBundle::default()
                            .with_allocation(AllocationBehavior::Nursery)
                            .with_safepoint(SafepointBehavior::Call),
                    ),
                ],
                MirTerminator::new(
                    MirTerminatorKind::Jump {
                        target: BlockId::new(1),
                        is_loop_backedge: false,
                    },
                    EffectBundle::default(),
                ),
            ),
            MirBlock::new(
                BlockId::new(1),
                vec![MirInstruction::new(
                    Some(result),
                    MirInstructionKind::BinaryI32 {
                        op: I32BinaryOp::Add,
                        lhs: yielded,
                        rhs: increment,
                    },
                    EffectBundle::default(),
                )],
                MirTerminator::new(
                    MirTerminatorKind::Return {
                        value: Some(result),
                    },
                    EffectBundle::default(),
                ),
            ),
        ],
    }
}

fn generator_abrupt_reentry_split_body() -> MirFunction {
    let generator = ValueId::new(1);
    let yielded = ValueId::new(2);
    let increment = ValueId::new(3);
    let normal_result = ValueId::new(4);
    let throw_input = ValueId::new(5);
    let throw_result = ValueId::new(6);
    let return_input = ValueId::new(7);
    let return_result = ValueId::new(8);
    let finally_value = ValueId::new(9);
    let resume_kind = ValueId::new(10);
    let throw_kind = ValueId::new(11);
    let is_throw = ValueId::new(12);

    MirFunction {
        name: "generator_abrupt_reentry_body".to_string(),
        entry: BlockId::new(0),
        environment: EnvironmentContract::default(),
        blocks: vec![
            MirBlock::new(
                BlockId::new(0),
                vec![
                    MirInstruction::new(
                        Some(generator),
                        MirInstructionKind::LoadArgument { index: 0 },
                        EffectBundle::default(),
                    ),
                    MirInstruction::new(
                        Some(yielded),
                        MirInstructionKind::LoadLocation {
                            base: generator,
                            location: MemoryLocation::Field(FieldId::new(0)),
                        },
                        EffectBundle::default(),
                    ),
                    MirInstruction::new(
                        Some(increment),
                        MirInstructionKind::ConstantI32(1),
                        EffectBundle::default(),
                    ),
                    MirInstruction::new(
                        None,
                        MirInstructionKind::Yield {
                            generator,
                            value: yielded,
                            resume_point: 1,
                        },
                        EffectBundle::default()
                            .with_allocation(AllocationBehavior::Nursery)
                            .with_safepoint(SafepointBehavior::Call),
                    ),
                ],
                MirTerminator::new(
                    MirTerminatorKind::Jump {
                        target: BlockId::new(1),
                        is_loop_backedge: false,
                    },
                    EffectBundle::default(),
                ),
            ),
            MirBlock::new(
                BlockId::new(1),
                vec![MirInstruction::new(
                    Some(normal_result),
                    MirInstructionKind::BinaryI32 {
                        op: I32BinaryOp::Add,
                        lhs: yielded,
                        rhs: increment,
                    },
                    EffectBundle::default(),
                )],
                MirTerminator::new(
                    MirTerminatorKind::Return {
                        value: Some(normal_result),
                    },
                    EffectBundle::default(),
                ),
            ),
            MirBlock::new(
                BlockId::new(2),
                vec![
                    MirInstruction::new(
                        Some(throw_input),
                        MirInstructionKind::LoadArgument { index: 3 },
                        EffectBundle::default(),
                    ),
                    MirInstruction::new(
                        Some(throw_result),
                        MirInstructionKind::BinaryI32 {
                            op: I32BinaryOp::Add,
                            lhs: yielded,
                            rhs: throw_input,
                        },
                        EffectBundle::default(),
                    ),
                ],
                MirTerminator::new(
                    MirTerminatorKind::Jump {
                        target: BlockId::new(4),
                        is_loop_backedge: false,
                    },
                    EffectBundle::default(),
                ),
            ),
            MirBlock::new(
                BlockId::new(3),
                vec![
                    MirInstruction::new(
                        Some(return_input),
                        MirInstructionKind::LoadArgument { index: 3 },
                        EffectBundle::default(),
                    ),
                    MirInstruction::new(
                        Some(return_result),
                        MirInstructionKind::BinaryI32 {
                            op: I32BinaryOp::Add,
                            lhs: yielded,
                            rhs: return_input,
                        },
                        EffectBundle::default(),
                    ),
                ],
                MirTerminator::new(
                    MirTerminatorKind::Jump {
                        target: BlockId::new(4),
                        is_loop_backedge: false,
                    },
                    EffectBundle::default(),
                ),
            ),
            MirBlock::new(
                BlockId::new(4),
                vec![
                    MirInstruction::new(
                        Some(finally_value),
                        MirInstructionKind::MergeValue {
                            inputs: vec![
                                (BlockId::new(2), throw_result),
                                (BlockId::new(3), return_result),
                            ],
                        },
                        EffectBundle::default(),
                    ),
                    MirInstruction::new(
                        Some(resume_kind),
                        MirInstructionKind::LoadArgument { index: 1 },
                        EffectBundle::default(),
                    ),
                    MirInstruction::new(
                        Some(throw_kind),
                        MirInstructionKind::ConstantI32(2),
                        EffectBundle::default(),
                    ),
                    MirInstruction::new(
                        Some(is_throw),
                        MirInstructionKind::BinaryI32 {
                            op: I32BinaryOp::Eq,
                            lhs: resume_kind,
                            rhs: throw_kind,
                        },
                        EffectBundle::default(),
                    ),
                ],
                MirTerminator::new(
                    MirTerminatorKind::Branch {
                        condition: is_throw,
                        then_target: BlockId::new(5),
                        else_target: BlockId::new(6),
                    },
                    EffectBundle::default(),
                ),
            ),
            MirBlock::new(
                BlockId::new(5),
                Vec::new(),
                MirTerminator::new(
                    MirTerminatorKind::Throw {
                        value: finally_value,
                    },
                    EffectBundle::default(),
                ),
            ),
            MirBlock::new(
                BlockId::new(6),
                Vec::new(),
                MirTerminator::new(
                    MirTerminatorKind::Return {
                        value: Some(finally_value),
                    },
                    EffectBundle::default(),
                ),
            ),
        ],
    }
}

fn generator_resume_split_config() -> GeneratorSplitConfig {
    GeneratorSplitConfig {
        outer_name: "generator_split_outer".to_string(),
        inner_name: "generator_split_inner".to_string(),
        generator_site: AllocationSiteId::new(80),
        metadata: CallableMetadataId::new(81),
        realm_argument_index: 0,
        receiver_argument_index: 1,
        initial_resume_point: 0,
        captured_arguments: vec![GeneratorObjectCapture {
            argument_index: 2,
            location: MemoryLocation::Field(FieldId::new(0)),
            edge_kind: HeapEdgeKind::TaggedValue,
            barrier: WriteBarrierPlan::Post,
        }],
        abrupt_resume_targets: Vec::new(),
        complete_return_helper: RuntimeHelperId::new(830),
        complete_throw_helper: RuntimeHelperId::new(831),
        invalid_resume_helper: RuntimeHelperId::new(832),
    }
}

fn generator_abrupt_resume_split_config() -> GeneratorSplitConfig {
    let mut config = generator_resume_split_config();
    config.abrupt_resume_targets = vec![GeneratorAbruptResumeTargets {
        resume_point: 1,
        throw_target: Some(BlockId::new(2)),
        return_target: Some(BlockId::new(3)),
    }];
    config
}

#[test]
fn hir_lowering_lowers_generator_creation_and_yield() {
    let lowered = lower_hir_to_mir(&generator_yield_hir())
        .expect("HIR lowering should preserve generator ops");
    let entry = &lowered.blocks[0];
    assert!(matches!(
        entry.instructions[0].kind,
        MirInstructionKind::MaterializeEnvironment { shape_id: 91 }
    ));
    assert_eq!(entry.instructions[0].result, Some(ValueId::new(5)));
    assert!(matches!(
        entry.instructions[4].kind,
        MirInstructionKind::CreateGeneratorObject {
            site,
            metadata,
            environment: Some(environment),
            realm,
            receiver,
            initial_resume_point: 0,
        } if site == AllocationSiteId::new(40)
            && metadata == CallableMetadataId::new(62)
            && environment == ValueId::new(5)
            && realm == ValueId::new(1)
            && receiver == ValueId::new(2)
    ));
    assert!(matches!(
        entry.instructions[5].kind,
        MirInstructionKind::Yield {
            generator,
            value,
            resume_point: 1,
        } if generator == ValueId::new(4) && value == ValueId::new(3)
    ));
}

#[test]
fn mir_lowering_expands_generator_creation_and_yield() {
    let lowered = lower_mir_to_lir(
        &lower_hir_to_mir(&generator_yield_hir()).expect("HIR lowering should succeed"),
    )
    .expect("MIR lowering should expand generator creation and yield");
    let entry = &lowered.blocks[0];
    assert!(matches!(
        entry.instructions[4],
        LirInstruction::Allocate {
            result,
            site,
            family: AllocationFamily::GeneratorObject,
        } if result == ValueId::new(4) && site == AllocationSiteId::new(40)
    ));
    assert!(matches!(
        entry.instructions[5],
        LirInstruction::Safepoint(ref safepoint)
            if safepoint.id == SafepointId::new(1)
                && safepoint.kind == SafepointBehavior::AllocationSlowPath
    ));
    assert!(matches!(
        entry.instructions[6],
        LirInstruction::InitializeGeneratorObject {
            generator,
            metadata,
            environment,
            realm,
            receiver,
            initial_resume_point: 0,
            ..
        } if generator == ValueId::new(4)
            && metadata == CallableMetadataId::new(62)
            && environment == Some(ValueId::new(5))
            && realm == ValueId::new(1)
            && receiver == ValueId::new(2)
    ));
    assert!(matches!(
        &entry.instructions[7],
        LirInstruction::Yield {
            generator,
            value,
            resume_point: 1,
            allocation: AllocationBehavior::Nursery,
            gc_point,
            ..
        } if *generator == ValueId::new(4)
            && *value == ValueId::new(3)
            && gc_point.id == SafepointId::new(2)
            && gc_point.kind == SafepointBehavior::Call
    ));
}

#[test]
fn generator_yield_safepoints_derive_generator_and_yield_roots() {
    let lowered = lower_mir_to_lir(
        &lower_hir_to_mir(&generator_yield_hir()).expect("HIR lowering should succeed"),
    )
    .expect("MIR lowering should expand generator creation and yield");
    let layout = derive_aot_function_layout(
        &lowered,
        &AotFunctionLayoutSeed {
            function_id: 7402,
            begin_offset: 0,
            end_offset: 48,
            unwind_record_id: 9402,
            unwind: unwind_record(9402),
            debug_record: debug_record(7402, 12402, 0, "tests/generator.ts", "yield_once", 40),
            safepoints: vec![
                AotSafepointLayoutSeed {
                    id: SafepointId::new(1),
                    code_offset: 12,
                    frame_size: 64,
                    values: vec![
                        StackMapValueLocation {
                            value: ValueId::new(1),
                            location_kind: StackMapLocationKind::Register,
                            root_kind_override: None,
                            register_id: 5,
                            offset_or_index: 0,
                            flags: 0,
                        },
                        StackMapValueLocation {
                            value: ValueId::new(2),
                            location_kind: StackMapLocationKind::Register,
                            root_kind_override: None,
                            register_id: 6,
                            offset_or_index: 0,
                            flags: 0,
                        },
                        StackMapValueLocation {
                            value: ValueId::new(3),
                            location_kind: StackMapLocationKind::CfaOffset,
                            root_kind_override: None,
                            register_id: 0,
                            offset_or_index: -8,
                            flags: 0,
                        },
                        StackMapValueLocation {
                            value: ValueId::new(4),
                            location_kind: StackMapLocationKind::CfaOffset,
                            root_kind_override: None,
                            register_id: 0,
                            offset_or_index: -16,
                            flags: 0,
                        },
                        StackMapValueLocation {
                            value: ValueId::new(5),
                            location_kind: StackMapLocationKind::FrameBaseOffset,
                            root_kind_override: None,
                            register_id: 0,
                            offset_or_index: -24,
                            flags: 0,
                        },
                    ],
                },
                AotSafepointLayoutSeed {
                    id: SafepointId::new(2),
                    code_offset: 28,
                    frame_size: 64,
                    values: vec![
                        StackMapValueLocation {
                            value: ValueId::new(3),
                            location_kind: StackMapLocationKind::Register,
                            root_kind_override: None,
                            register_id: 7,
                            offset_or_index: 0,
                            flags: 0,
                        },
                        StackMapValueLocation {
                            value: ValueId::new(4),
                            location_kind: StackMapLocationKind::FrameBaseOffset,
                            root_kind_override: None,
                            register_id: 0,
                            offset_or_index: -8,
                            flags: 0,
                        },
                    ],
                },
            ],
        },
    )
    .expect("AOT layout derivation should keep generator safepoint roots");

    assert_eq!(layout.safepoints.len(), 2);
    assert_eq!(
        layout.safepoints[1].roots,
        vec![
            StackMapRootBinding {
                value: ValueId::new(3),
                location_kind: StackMapLocationKind::Register,
                root_kind: ts4::runtime::gc::aot_stack_map_registry::StackMapRootKind::TaggedValue,
                register_id: 7,
                offset_or_index: 0,
                flags: 0,
            },
            StackMapRootBinding {
                value: ValueId::new(4),
                location_kind: StackMapLocationKind::FrameBaseOffset,
                root_kind: ts4::runtime::gc::aot_stack_map_registry::StackMapRootKind::HeapObject,
                register_id: 0,
                offset_or_index: -8,
                flags: 0,
            },
        ]
    );
}

#[test]
fn generator_resume_split_builds_outer_wrapper_and_inner_dispatch() {
    let split = split_generator_resume_function(
        &generator_resume_split_body(),
        &generator_resume_split_config(),
    )
    .expect("generator splitter should build outer and inner MIR functions");

    let outer = &split.outer.blocks[0];
    let realm_value = outer.instructions[0]
        .result
        .expect("outer wrapper should load the realm argument");
    let receiver_value = outer.instructions[1]
        .result
        .expect("outer wrapper should load the receiver argument");
    let captured = outer.instructions[2]
        .result
        .expect("outer wrapper should load captured arguments");
    let generator = outer.instructions[3]
        .result
        .expect("generator creation should define a result");

    assert!(matches!(
        outer.instructions[3].kind,
        MirInstructionKind::CreateGeneratorObject {
            site,
            metadata,
            environment: None,
            realm,
            receiver,
            initial_resume_point: 0,
        } if site == AllocationSiteId::new(80)
            && metadata == CallableMetadataId::new(81)
            && realm == realm_value
            && receiver == receiver_value
    ));
    assert!(matches!(
        outer.instructions[4].kind,
        MirInstructionKind::StoreLocation {
            base,
            location: MemoryLocation::Field(field),
            value,
            edge_kind: HeapEdgeKind::TaggedValue,
        } if base == generator && field == FieldId::new(0) && value == captured
    ));
    assert!(matches!(
        outer.terminator.kind,
        MirTerminatorKind::Return { value: Some(returned) } if returned == generator
    ));

    let inner_dispatch = split
        .inner
        .blocks
        .iter()
        .find(|block| block.id == split.inner.entry)
        .expect("inner dispatch entry should exist");
    assert!(matches!(
        inner_dispatch.terminator.kind,
        MirTerminatorKind::Branch {
            then_target,
            ..
        } if then_target == BlockId::new(0)
    ));

    let suspended_block = split
        .inner
        .blocks
        .iter()
        .find(|block| block.id == BlockId::new(0))
        .expect("rewritten yield block should exist");
    assert!(matches!(
        suspended_block
            .instructions
            .last()
            .expect("yield should remain")
            .kind,
        MirInstructionKind::Yield {
            resume_point: 1,
            ..
        }
    ));
    assert!(matches!(
        suspended_block.terminator.kind,
        MirTerminatorKind::Return { value: None }
    ));

    assert!(
        split.inner.blocks.iter().any(|block| {
            block.instructions.iter().any(|instruction| {
                matches!(
                    instruction.kind,
                    MirInstructionKind::Call {
                        target: CallTarget::RuntimeHelper(helper),
                        ..
                    } if helper == RuntimeHelperId::new(830) || helper == RuntimeHelperId::new(831)
                )
            })
        }),
        "generator splitter should materialize abrupt completion helper blocks"
    );
}

#[test]
fn generator_resume_split_spills_pre_yield_values_through_generator_object() {
    let split = split_generator_resume_function(
        &generator_resume_split_body(),
        &generator_resume_split_config(),
    )
    .expect("generator splitter should spill live values through the generator object");
    let suspended_block = split
        .inner
        .blocks
        .iter()
        .find(|block| block.id == BlockId::new(0))
        .expect("rewritten yield block should exist");
    assert!(
        suspended_block
            .instructions
            .iter()
            .any(|instruction| matches!(
                instruction.kind,
                MirInstructionKind::StoreLocation {
                    base,
                    location: MemoryLocation::Field(field),
                    value,
                    edge_kind: HeapEdgeKind::TaggedValue,
                } if base == ValueId::new(1)
                    && field == FieldId::new(1)
                    && value == ValueId::new(2)
            )),
        "yield block should spill the captured yielded value"
    );
    assert!(
        suspended_block
            .instructions
            .iter()
            .any(|instruction| matches!(
                instruction.kind,
                MirInstructionKind::StoreLocation {
                    base,
                    location: MemoryLocation::Field(field),
                    value,
                    edge_kind: HeapEdgeKind::TaggedValue,
                } if base == ValueId::new(1)
                    && field == FieldId::new(2)
                    && value == ValueId::new(3)
            )),
        "yield block should spill the pre-yield increment constant"
    );

    let continuation_block = split
        .inner
        .blocks
        .iter()
        .find(|block| block.id == BlockId::new(1))
        .expect("rewritten continuation block should exist");
    let reloaded_yielded = continuation_block
        .instructions
        .iter()
        .find_map(|instruction| match instruction.kind {
            MirInstructionKind::LoadLocation {
                base,
                location: MemoryLocation::Field(field),
            } if base != ValueId::new(1) && field == FieldId::new(1) => instruction.result,
            _ => None,
        })
        .expect("continuation should reload the yielded value");
    let reloaded_increment = continuation_block
        .instructions
        .iter()
        .find_map(|instruction| match instruction.kind {
            MirInstructionKind::LoadLocation {
                base,
                location: MemoryLocation::Field(field),
            } if base != ValueId::new(1) && field == FieldId::new(2) => instruction.result,
            _ => None,
        })
        .expect("continuation should reload the increment value");
    assert!(
        continuation_block
            .instructions
            .iter()
            .any(|instruction| matches!(
                instruction.kind,
                MirInstructionKind::BinaryI32 {
                    op: I32BinaryOp::Add,
                    lhs,
                    rhs,
                } if lhs == reloaded_yielded && rhs == reloaded_increment
            )),
        "continuation should use the reloaded generator spills"
    );
}

#[test]
fn generator_resume_split_reenters_configured_throw_and_return_paths() {
    let split = split_generator_resume_function(
        &generator_abrupt_reentry_split_body(),
        &generator_abrupt_resume_split_config(),
    )
    .expect("generator splitter should route abrupt resumes through configured re-entry paths");

    let throw_reentry = split
        .inner
        .blocks
        .iter()
        .find(|block| block.id == BlockId::new(2))
        .expect("throw re-entry block should be preserved");
    assert!(
        throw_reentry
            .instructions
            .iter()
            .any(|instruction| matches!(
                instruction.kind,
                MirInstructionKind::LoadArgument { index: 3 }
            )),
        "throw re-entry should observe the abrupt payload"
    );
    assert!(
        throw_reentry
            .instructions
            .iter()
            .any(|instruction| matches!(
                instruction.kind,
                MirInstructionKind::LoadLocation {
                    location: MemoryLocation::Field(field),
                    ..
                } if field == FieldId::new(1)
            )),
        "throw re-entry should reload spilled pre-yield state"
    );

    let return_reentry = split
        .inner
        .blocks
        .iter()
        .find(|block| block.id == BlockId::new(3))
        .expect("return re-entry block should be preserved");
    assert!(
        return_reentry
            .instructions
            .iter()
            .any(|instruction| matches!(
                instruction.kind,
                MirInstructionKind::LoadArgument { index: 3 }
            )),
        "return re-entry should observe the abrupt payload"
    );
    assert!(
        return_reentry
            .instructions
            .iter()
            .any(|instruction| matches!(
                instruction.kind,
                MirInstructionKind::LoadLocation {
                    location: MemoryLocation::Field(field),
                    ..
                } if field == FieldId::new(1)
            )),
        "return re-entry should reload spilled pre-yield state"
    );

    let finally_block = split
        .inner
        .blocks
        .iter()
        .find(|block| block.id == BlockId::new(4))
        .expect("shared finally block should be preserved");
    assert!(matches!(
        finally_block.instructions[0].kind,
        MirInstructionKind::MergeValue { ref inputs }
            if inputs == &vec![
                (BlockId::new(2), ValueId::new(6)),
                (BlockId::new(3), ValueId::new(8)),
            ]
    ));
    assert!(matches!(
        finally_block.terminator.kind,
        MirTerminatorKind::Branch {
            then_target,
            else_target,
            ..
        } if then_target == BlockId::new(5) && else_target == BlockId::new(6)
    ));

    assert!(
        !split.inner.blocks.iter().any(|block| {
            if let [
                MirInstruction {
                    kind: MirInstructionKind::LoadArgument { index: 0 },
                    ..
                },
                MirInstruction {
                    kind: MirInstructionKind::LoadArgument { index: 3 },
                    ..
                },
                MirInstruction {
                    kind:
                        MirInstructionKind::Call {
                            target: CallTarget::RuntimeHelper(helper),
                            ..
                        },
                    ..
                },
            ] = block.instructions.as_slice()
            {
                *helper == RuntimeHelperId::new(830) || *helper == RuntimeHelperId::new(831)
            } else {
                false
            }
        }),
        "configured abrupt re-entry should avoid dedicated throw/return helper-only blocks"
    );
}

#[test]
fn generator_resume_split_lowers_to_existing_mir_and_lir_yield_ops() {
    let split = split_generator_resume_function(
        &generator_resume_split_body(),
        &generator_resume_split_config(),
    )
    .expect("generator splitter should produce MIR");
    let outer = lower_mir_to_lir(&split.outer).expect("outer wrapper should lower to LIR");
    let inner =
        lower_mir_to_lir(&split.inner).expect("inner resume dispatcher should lower to LIR");

    assert!(
        outer
            .blocks
            .iter()
            .flat_map(|block| &block.instructions)
            .any(|instruction| matches!(
                instruction,
                LirInstruction::InitializeGeneratorObject {
                    metadata,
                    ..
                } if *metadata == CallableMetadataId::new(81)
            ))
    );
    assert!(
        inner
            .blocks
            .iter()
            .flat_map(|block| &block.instructions)
            .any(|instruction| matches!(
                instruction,
                LirInstruction::Yield {
                    resume_point: 1,
                    ..
                }
            ))
    );
}

#[test]
fn generator_resume_split_validates_unknown_abrupt_reentry_points() {
    let mut config = generator_resume_split_config();
    config.abrupt_resume_targets = vec![GeneratorAbruptResumeTargets {
        resume_point: 99,
        throw_target: Some(BlockId::new(1)),
        return_target: None,
    }];

    let error = split_generator_resume_function(&generator_resume_split_body(), &config)
        .expect_err("unknown abrupt re-entry points should be rejected");
    assert!(
        error
            .to_string()
            .contains("generator abrupt re-entry references unknown resume point 99")
    );
}

fn escape_propagation_test_function() -> MirFunction {
    let realm = ValueId::new(1);
    let escaping_root = ValueId::new(2);
    let escaping_child = ValueId::new(3);
    let escaping_grandchild = ValueId::new(4);
    let local_environment = ValueId::new(5);
    let local_closure = ValueId::new(6);
    let local_owner = ValueId::new(7);

    MirFunction {
        name: "escape_propagation_test".to_string(),
        entry: BlockId::new(0),
        environment: EnvironmentContract {
            lexical_shape_id: Some(88),
            ..EnvironmentContract::default()
        },
        blocks: vec![MirBlock::new(
            BlockId::new(0),
            vec![
                MirInstruction::new(
                    Some(realm),
                    MirInstructionKind::LoadArgument { index: 0 },
                    EffectBundle::default(),
                ),
                MirInstruction::new(
                    Some(escaping_root),
                    MirInstructionKind::Allocate {
                        site: AllocationSiteId::new(700),
                        family: AllocationFamily::Object,
                    },
                    EffectBundle::default(),
                ),
                MirInstruction::new(
                    Some(escaping_child),
                    MirInstructionKind::Allocate {
                        site: AllocationSiteId::new(701),
                        family: AllocationFamily::Object,
                    },
                    EffectBundle::default(),
                ),
                MirInstruction::new(
                    Some(escaping_grandchild),
                    MirInstructionKind::Allocate {
                        site: AllocationSiteId::new(702),
                        family: AllocationFamily::Object,
                    },
                    EffectBundle::default(),
                ),
                MirInstruction::new(
                    None,
                    MirInstructionKind::StoreLocation {
                        base: escaping_root,
                        location: MemoryLocation::Field(FieldId::new(0)),
                        value: escaping_child,
                        edge_kind: HeapEdgeKind::TaggedValue,
                    },
                    EffectBundle::default().with_barrier(WriteBarrierPlan::PreAndPost),
                ),
                MirInstruction::new(
                    None,
                    MirInstructionKind::StoreLocation {
                        base: escaping_child,
                        location: MemoryLocation::Field(FieldId::new(1)),
                        value: escaping_grandchild,
                        edge_kind: HeapEdgeKind::TaggedValue,
                    },
                    EffectBundle::default().with_barrier(WriteBarrierPlan::PreAndPost),
                ),
                MirInstruction::new(
                    Some(local_environment),
                    MirInstructionKind::MaterializeEnvironment { shape_id: 88 },
                    EffectBundle::default(),
                ),
                MirInstruction::new(
                    Some(local_closure),
                    MirInstructionKind::CreateClosure {
                        site: AllocationSiteId::new(703),
                        metadata: CallableMetadataId::new(89),
                        environment: Some(local_environment),
                        realm,
                        home_object: None,
                    },
                    EffectBundle::default()
                        .with_allocation(AllocationBehavior::Nursery)
                        .with_safepoint(SafepointBehavior::AllocationSlowPath),
                ),
                MirInstruction::new(
                    Some(local_owner),
                    MirInstructionKind::Allocate {
                        site: AllocationSiteId::new(704),
                        family: AllocationFamily::Object,
                    },
                    EffectBundle::default(),
                ),
                MirInstruction::new(
                    None,
                    MirInstructionKind::StoreLocation {
                        base: local_owner,
                        location: MemoryLocation::Field(FieldId::new(2)),
                        value: local_closure,
                        edge_kind: HeapEdgeKind::TaggedValue,
                    },
                    EffectBundle::default().with_barrier(WriteBarrierPlan::PreAndPost),
                ),
                MirInstruction::new(
                    None,
                    MirInstructionKind::Call {
                        target: CallTarget::ManagedFunction(51),
                        abi: CallAbi::Managed,
                        args: vec![escaping_root],
                        host_wait: None,
                    },
                    EffectBundle::default().with_safepoint(SafepointBehavior::Call),
                ),
            ],
            MirTerminator::new(
                MirTerminatorKind::Return { value: None },
                EffectBundle::default(),
            ),
        )],
    }
}

#[test]
fn escape_analysis_classifies_transitive_and_local_candidates() {
    let function = escape_propagation_test_function();
    let analysis = analyze_mir_escapes(&function).expect("escape analysis should succeed");

    assert_eq!(analysis.summary.candidates, 6);
    assert_eq!(analysis.summary.escaping, 3);
    assert_eq!(analysis.summary.non_escaping, 3);

    assert!(!analysis.is_non_escaping(ValueId::new(2)));
    assert!(!analysis.is_non_escaping(ValueId::new(3)));
    assert!(!analysis.is_non_escaping(ValueId::new(4)));
    assert!(analysis.is_non_escaping(ValueId::new(5)));
    assert!(analysis.is_non_escaping(ValueId::new(6)));
    assert!(analysis.is_non_escaping(ValueId::new(7)));

    assert!(
        analysis
            .candidate(ValueId::new(2))
            .expect("root allocation should be tracked")
            .reasons
            .contains(&EscapeReason::PassedToCall)
    );
    assert!(
        analysis
            .candidate(ValueId::new(3))
            .expect("child allocation should be tracked")
            .reasons
            .contains(&EscapeReason::ReachableFrom(ValueId::new(2)))
    );
    assert!(
        analysis
            .candidate(ValueId::new(4))
            .expect("grandchild allocation should be tracked")
            .reasons
            .contains(&EscapeReason::ReachableFrom(ValueId::new(3)))
    );
    assert!(
        analysis
            .candidate(ValueId::new(7))
            .expect("local owner should be tracked")
            .retains
            .contains(&ValueId::new(6))
    );
    assert!(
        analysis
            .candidate(ValueId::new(6))
            .expect("local closure should be tracked")
            .retains
            .contains(&ValueId::new(5))
    );

    let optimized = optimize_mir(&function).expect("optimizer should preserve escape analysis");
    assert_eq!(optimized.escape_analysis.summary, analysis.summary);
}

#[test]
fn escape_analysis_propagates_through_merge_aliases() {
    let external = ValueId::new(1);
    let condition = ValueId::new(2);
    let local = ValueId::new(3);
    let merged = ValueId::new(4);
    let function = MirFunction {
        name: "escape_merge".to_string(),
        entry: BlockId::new(0),
        environment: EnvironmentContract::default(),
        blocks: vec![
            MirBlock::new(
                BlockId::new(0),
                vec![
                    MirInstruction::new(
                        Some(external),
                        MirInstructionKind::LoadArgument { index: 0 },
                        EffectBundle::default(),
                    ),
                    MirInstruction::new(
                        Some(condition),
                        MirInstructionKind::LoadArgument { index: 1 },
                        EffectBundle::default(),
                    ),
                    MirInstruction::new(
                        Some(local),
                        MirInstructionKind::Allocate {
                            site: AllocationSiteId::new(710),
                            family: AllocationFamily::Object,
                        },
                        EffectBundle::default(),
                    ),
                ],
                MirTerminator::new(
                    MirTerminatorKind::Branch {
                        condition,
                        then_target: BlockId::new(1),
                        else_target: BlockId::new(2),
                    },
                    EffectBundle::default(),
                ),
            ),
            MirBlock::new(
                BlockId::new(1),
                Vec::new(),
                MirTerminator::new(
                    MirTerminatorKind::Jump {
                        target: BlockId::new(3),
                        is_loop_backedge: false,
                    },
                    EffectBundle::default(),
                ),
            ),
            MirBlock::new(
                BlockId::new(2),
                Vec::new(),
                MirTerminator::new(
                    MirTerminatorKind::Jump {
                        target: BlockId::new(3),
                        is_loop_backedge: false,
                    },
                    EffectBundle::default(),
                ),
            ),
            MirBlock::new(
                BlockId::new(3),
                vec![
                    MirInstruction::new(
                        Some(merged),
                        MirInstructionKind::MergeValue {
                            inputs: vec![(BlockId::new(1), local), (BlockId::new(2), external)],
                        },
                        EffectBundle::default(),
                    ),
                    MirInstruction::new(
                        None,
                        MirInstructionKind::Call {
                            target: CallTarget::ManagedFunction(52),
                            abi: CallAbi::Managed,
                            args: vec![merged],
                            host_wait: None,
                        },
                        EffectBundle::default().with_safepoint(SafepointBehavior::Call),
                    ),
                ],
                MirTerminator::new(
                    MirTerminatorKind::Return { value: None },
                    EffectBundle::default(),
                ),
            ),
        ],
    };

    let analysis = analyze_mir_escapes(&function).expect("escape analysis should handle merges");
    assert_eq!(analysis.summary.candidates, 1);
    assert_eq!(analysis.summary.escaping, 1);
    assert!(
        analysis
            .candidate(local)
            .expect("local allocation should be tracked")
            .reasons
            .contains(&EscapeReason::PassedToCall)
    );
}

#[test]
fn escape_analysis_conservatively_escapes_loaded_aggregate_children() {
    let owner = ValueId::new(1);
    let child = ValueId::new(2);
    let loaded = ValueId::new(3);
    let function = MirFunction {
        name: "escape_loaded_child".to_string(),
        entry: BlockId::new(0),
        environment: EnvironmentContract::default(),
        blocks: vec![MirBlock::new(
            BlockId::new(0),
            vec![
                MirInstruction::new(
                    Some(owner),
                    MirInstructionKind::Allocate {
                        site: AllocationSiteId::new(720),
                        family: AllocationFamily::Object,
                    },
                    EffectBundle::default(),
                ),
                MirInstruction::new(
                    Some(child),
                    MirInstructionKind::Allocate {
                        site: AllocationSiteId::new(721),
                        family: AllocationFamily::Object,
                    },
                    EffectBundle::default(),
                ),
                MirInstruction::new(
                    None,
                    MirInstructionKind::StoreLocation {
                        base: owner,
                        location: MemoryLocation::Field(FieldId::new(0)),
                        value: child,
                        edge_kind: HeapEdgeKind::TaggedValue,
                    },
                    EffectBundle::default().with_barrier(WriteBarrierPlan::PreAndPost),
                ),
                MirInstruction::new(
                    Some(loaded),
                    MirInstructionKind::LoadLocation {
                        base: owner,
                        location: MemoryLocation::Field(FieldId::new(0)),
                    },
                    EffectBundle::default(),
                ),
            ],
            MirTerminator::new(
                MirTerminatorKind::Return { value: None },
                EffectBundle::default(),
            ),
        )],
    };

    let analysis =
        analyze_mir_escapes(&function).expect("escape analysis should conservatively handle loads");
    assert_eq!(analysis.summary.candidates, 2);
    assert_eq!(analysis.summary.escaping, 1);
    assert!(analysis.is_non_escaping(owner));
    assert!(!analysis.is_non_escaping(child));
    assert!(
        analysis
            .candidate(child)
            .expect("child allocation should be tracked")
            .reasons
            .contains(&EscapeReason::LoadedFromAggregate(owner))
    );
}
