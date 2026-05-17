use std::collections::BTreeMap;

use ts4::compiler::{
    AllocationBehavior, AllocationFamily, AllocationSiteId, BlockId, CallAbi, CallTarget,
    EffectBundle, EnvironmentContract, I32BinaryOp, LirInstruction, MirBlock, MirFunction,
    MirInstruction, MirInstructionKind, MirSpecializationCacheKey, MirSpecializationConfig,
    MirTerminator, MirTerminatorKind, SpecializationArgument, SpecializationEvidence, ValueId,
    ValueRefinement, lower_mir_specializations, plan_mir_specializations,
    plan_mir_specializations_with_evidence,
};
use ts4::frontend::{
    FileId, JsxMode, ParseGoal, ParseOptions, SourceText, bind_parsed_source, check_parsed_source,
    lower_checked_specialization_evidence, parse_source,
};

fn specialization_callee(name: &str) -> MirFunction {
    let receiver = ValueId::new(1);
    let index = ValueId::new(2);
    let refined = ValueId::new(3);
    let one = ValueId::new(4);
    let sum = ValueId::new(5);

    MirFunction {
        name: name.to_string(),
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
                    Some(index),
                    MirInstructionKind::LoadArgument { index: 1 },
                    EffectBundle::default(),
                ),
                MirInstruction::new(
                    Some(refined),
                    MirInstructionKind::RefineValue {
                        value: receiver,
                        refinement: ValueRefinement::ObjectFamily(AllocationFamily::Array),
                    },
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
                        lhs: index,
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
    }
}

fn caller_with_array_argument(name: &str, callee_id: u32, constant: i32) -> MirFunction {
    let array = ValueId::new(1);
    let constant_value = ValueId::new(2);
    let result = ValueId::new(3);

    MirFunction {
        name: name.to_string(),
        entry: BlockId::new(0),
        environment: EnvironmentContract::default(),
        blocks: vec![MirBlock::new(
            BlockId::new(0),
            vec![
                MirInstruction::new(
                    Some(array),
                    MirInstructionKind::Allocate {
                        site: AllocationSiteId::new(1),
                        family: AllocationFamily::Array,
                    },
                    EffectBundle::default()
                        .with_allocation(AllocationBehavior::Nursery)
                        .with_safepoint(ts4::compiler::SafepointBehavior::AllocationSlowPath),
                ),
                MirInstruction::new(
                    Some(constant_value),
                    MirInstructionKind::ConstantI32(constant),
                    EffectBundle::default(),
                ),
                MirInstruction::new(
                    Some(result),
                    MirInstructionKind::Call {
                        target: CallTarget::ManagedFunction(callee_id),
                        abi: CallAbi::Managed,
                        args: vec![array, constant_value],
                        host_wait: None,
                    },
                    EffectBundle::default().with_safepoint(ts4::compiler::SafepointBehavior::Call),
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

fn caller_with_loaded_arguments(name: &str, callee_id: u32) -> MirFunction {
    let receiver = ValueId::new(1);
    let index = ValueId::new(2);
    let result = ValueId::new(3);

    MirFunction {
        name: name.to_string(),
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
                    Some(index),
                    MirInstructionKind::LoadArgument { index: 1 },
                    EffectBundle::default(),
                ),
                MirInstruction::new(
                    Some(result),
                    MirInstructionKind::Call {
                        target: CallTarget::ManagedFunction(callee_id),
                        abi: CallAbi::Managed,
                        args: vec![receiver, index],
                        host_wait: None,
                    },
                    EffectBundle::default().with_safepoint(ts4::compiler::SafepointBehavior::Call),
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

fn checked_typescript_script(text: &str) -> (SourceText, ts4::frontend::CheckedSource) {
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
    (source, checked)
}

#[test]
fn plans_specialization_from_allocation_family_and_constant_arguments() {
    let mut functions = BTreeMap::new();
    functions.insert(7, caller_with_array_argument("caller", 42, 9));
    functions.insert(42, specialization_callee("callee"));

    let plan = plan_mir_specializations(&functions, MirSpecializationConfig::default())
        .expect("specialization planning should succeed");

    assert_eq!(plan.summary.planned_specializations, 1);
    assert_eq!(plan.summary.planned_sites, 1);
    assert_eq!(plan.specializations.len(), 1);

    let specialization = &plan.specializations[0];
    assert_eq!(specialization.callee, 42);
    assert_eq!(
        specialization.key.arguments,
        vec![
            SpecializationArgument {
                index: 0,
                evidence: SpecializationEvidence::ObjectFamily(AllocationFamily::Array),
            },
            SpecializationArgument {
                index: 1,
                evidence: SpecializationEvidence::I32Constant(9),
            },
        ]
    );
    assert_eq!(specialization.sites.len(), 1);
    assert_eq!(specialization.sites[0].caller, 7);
    assert_eq!(specialization.sites[0].caller_name, "caller");
}

#[test]
fn deduplicates_equal_specializations_across_call_sites() {
    let mut functions = BTreeMap::new();
    functions.insert(1, caller_with_array_argument("caller_a", 42, 9));
    functions.insert(2, caller_with_array_argument("caller_b", 42, 9));
    functions.insert(42, specialization_callee("callee"));

    let plan = plan_mir_specializations(&functions, MirSpecializationConfig::default())
        .expect("specialization planning should succeed");

    assert_eq!(plan.summary.planned_specializations, 1);
    assert_eq!(plan.summary.planned_sites, 2);
    assert_eq!(plan.specializations.len(), 1);
    assert_eq!(plan.specializations[0].sites.len(), 2);
}

#[test]
fn rejects_callees_that_require_materialized_environments() {
    let mut callee = specialization_callee("eval_visible");
    callee.environment = EnvironmentContract {
        lexical_shape_id: Some(11),
        direct_eval_visible: true,
        cross_vthread_shared: false,
        lifted_slots: Vec::new(),
    };

    let mut functions = BTreeMap::new();
    functions.insert(1, caller_with_array_argument("caller", 42, 9));
    functions.insert(42, callee);

    let plan = plan_mir_specializations(&functions, MirSpecializationConfig::default())
        .expect("specialization planning should succeed");

    assert!(plan.specializations.is_empty());
    assert_eq!(plan.summary.rejected_environment, 1);
}

#[test]
fn enforces_per_callee_variant_budgets() {
    let mut functions = BTreeMap::new();
    functions.insert(1, caller_with_array_argument("caller_a", 42, 1));
    functions.insert(2, caller_with_array_argument("caller_b", 42, 2));
    functions.insert(3, caller_with_array_argument("caller_c", 42, 3));
    functions.insert(42, specialization_callee("callee"));

    let plan = plan_mir_specializations(
        &functions,
        MirSpecializationConfig {
            max_variants_per_function: 2,
            max_key_arguments: 3,
        },
    )
    .expect("specialization planning should succeed");

    assert_eq!(plan.summary.planned_specializations, 2);
    assert_eq!(plan.summary.planned_sites, 2);
    assert_eq!(plan.summary.rejected_budget, 1);
    assert_eq!(plan.specializations.len(), 2);
}

#[test]
fn planner_accepts_frontend_emitted_shape_and_constant_evidence() {
    let mut functions = BTreeMap::new();
    functions.insert(7, caller_with_loaded_arguments("caller", 42));
    functions.insert(42, specialization_callee("callee"));

    let baseline = plan_mir_specializations(&functions, MirSpecializationConfig::default())
        .expect("baseline specialization planning should succeed");
    assert!(baseline.specializations.is_empty());
    assert_eq!(baseline.summary.rejected_no_evidence, 1);

    let (_, checked) = checked_typescript_script("callee([1], 9);\n");
    let array_span = checked
        .specialization_evidence
        .iter()
        .find(|fact| fact.evidence == SpecializationEvidence::ObjectFamily(AllocationFamily::Array))
        .map(|fact| fact.span)
        .expect("array literal evidence should be present");
    let constant_span = checked
        .specialization_evidence
        .iter()
        .find(|fact| fact.evidence == SpecializationEvidence::I32Constant(9))
        .map(|fact| fact.span)
        .expect("numeric literal evidence should be present");
    let external = lower_checked_specialization_evidence(
        7,
        &checked,
        &[
            (array_span, ValueId::new(1)),
            (constant_span, ValueId::new(2)),
        ],
    );

    let plan = plan_mir_specializations_with_evidence(
        &functions,
        &external,
        MirSpecializationConfig::default(),
    )
    .expect("specialization planning with frontend evidence should succeed");

    assert_eq!(plan.summary.planned_specializations, 1);
    assert_eq!(plan.summary.planned_sites, 1);
    assert_eq!(plan.specializations.len(), 1);
    assert_eq!(
        plan.specializations[0].key.arguments,
        vec![
            SpecializationArgument {
                index: 0,
                evidence: SpecializationEvidence::ObjectFamily(AllocationFamily::Array),
            },
            SpecializationArgument {
                index: 1,
                evidence: SpecializationEvidence::I32Constant(9),
            },
        ]
    );
}

#[test]
fn lowers_specializations_into_cloned_functions_and_rewrites_call_sites() {
    let mut functions = BTreeMap::new();
    functions.insert(7, caller_with_array_argument("caller", 42, 9));
    functions.insert(42, specialization_callee("callee"));

    let plan = plan_mir_specializations(&functions, MirSpecializationConfig::default())
        .expect("specialization planning should succeed");
    let lowered =
        lower_mir_specializations(&functions, &plan).expect("specialization lowering should work");

    assert_eq!(lowered.summary.emitted_variants, 1);
    assert_eq!(lowered.summary.rewritten_sites, 1);
    assert_eq!(lowered.summary.materialized_constants, 1);
    assert_eq!(lowered.summary.materialized_refinements, 1);
    assert_eq!(lowered.variants.len(), 1);

    let variant = &lowered.variants[0];
    assert_eq!(variant.function_id, 43);
    assert_eq!(
        variant.cache_key,
        MirSpecializationCacheKey {
            callee: 42,
            key: plan.specializations[0].key.clone(),
        }
    );
    assert_eq!(
        variant.function.name,
        "callee$spec$a0_family_array_a1_const_9"
    );

    let caller = lowered
        .functions
        .get(&7)
        .expect("caller should stay in the lowered function map");
    let call = caller.blocks[0]
        .instructions
        .iter()
        .find_map(|instruction| match &instruction.kind {
            MirInstructionKind::Call { target, .. } => Some(target),
            _ => None,
        })
        .expect("caller should keep a call instruction");
    assert_eq!(call, &CallTarget::ManagedFunction(43));

    let variant_function = lowered
        .functions
        .get(&43)
        .expect("specialized clone should be added to the lowered function map");
    assert_eq!(variant_function, &variant.function);
}

#[test]
fn specialization_clones_materialize_evidence_before_optimization_and_lir_lowering() {
    let mut functions = BTreeMap::new();
    functions.insert(7, caller_with_array_argument("caller", 42, 9));
    functions.insert(42, specialization_callee("callee"));

    let plan = plan_mir_specializations(&functions, MirSpecializationConfig::default())
        .expect("specialization planning should succeed");
    let lowered =
        lower_mir_specializations(&functions, &plan).expect("specialization lowering should work");
    let variant = &lowered.variants[0];

    let constants = variant.function.blocks[0]
        .instructions
        .iter()
        .filter_map(|instruction| match instruction.kind {
            MirInstructionKind::ConstantI32(value) => Some(value),
            _ => None,
        })
        .collect::<Vec<_>>();
    assert!(
        constants.contains(&9),
        "specialized clone should materialize constant arguments"
    );
    let array_refinement_count = variant.function.blocks[0]
        .instructions
        .iter()
        .filter(|instruction| {
            matches!(
                instruction.kind,
                MirInstructionKind::RefineValue {
                    refinement: ValueRefinement::ObjectFamily(AllocationFamily::Array),
                    ..
                }
            )
        })
        .count();
    assert!(
        array_refinement_count <= 1,
        "specialized clone should collapse redundant array-family guards to a single proof-carrying refinement"
    );
    assert!(
        variant
            .lir
            .blocks
            .iter()
            .any(
                |block| block.instructions.iter().any(|instruction| matches!(
                    instruction,
                    LirInstruction::ConstantI32 { value: 9, .. }
                ))
            ),
        "specialized LIR should preserve the materialized constant argument"
    );
}

#[test]
fn specialization_lowering_propagates_rewritten_internal_calls_into_clones() {
    let shared_array = ValueId::new(1);
    let constant_value = ValueId::new(2);
    let inner_result = ValueId::new(3);
    let outer_result = ValueId::new(4);
    let refined_array = ValueId::new(5);
    let increment = ValueId::new(6);
    let incremented_constant = ValueId::new(7);

    let caller = MirFunction {
        name: "root".to_string(),
        entry: BlockId::new(0),
        environment: EnvironmentContract::default(),
        blocks: vec![MirBlock::new(
            BlockId::new(0),
            vec![
                MirInstruction::new(
                    Some(shared_array),
                    MirInstructionKind::Allocate {
                        site: AllocationSiteId::new(1),
                        family: AllocationFamily::Array,
                    },
                    EffectBundle::default()
                        .with_allocation(AllocationBehavior::Nursery)
                        .with_safepoint(ts4::compiler::SafepointBehavior::AllocationSlowPath),
                ),
                MirInstruction::new(
                    Some(constant_value),
                    MirInstructionKind::ConstantI32(9),
                    EffectBundle::default(),
                ),
                MirInstruction::new(
                    Some(outer_result),
                    MirInstructionKind::Call {
                        target: CallTarget::ManagedFunction(42),
                        abi: CallAbi::Managed,
                        args: vec![shared_array, constant_value],
                        host_wait: None,
                    },
                    EffectBundle::default().with_safepoint(ts4::compiler::SafepointBehavior::Call),
                ),
            ],
            MirTerminator::new(
                MirTerminatorKind::Return {
                    value: Some(outer_result),
                },
                EffectBundle::default(),
            ),
        )],
    };

    let middle = MirFunction {
        name: "middle".to_string(),
        entry: BlockId::new(0),
        environment: EnvironmentContract::default(),
        blocks: vec![MirBlock::new(
            BlockId::new(0),
            vec![
                MirInstruction::new(
                    Some(shared_array),
                    MirInstructionKind::LoadArgument { index: 0 },
                    EffectBundle::default(),
                ),
                MirInstruction::new(
                    Some(constant_value),
                    MirInstructionKind::LoadArgument { index: 1 },
                    EffectBundle::default(),
                ),
                MirInstruction::new(
                    Some(refined_array),
                    MirInstructionKind::RefineValue {
                        value: shared_array,
                        refinement: ValueRefinement::ObjectFamily(AllocationFamily::Array),
                    },
                    EffectBundle::default(),
                ),
                MirInstruction::new(
                    Some(increment),
                    MirInstructionKind::ConstantI32(0),
                    EffectBundle::default(),
                ),
                MirInstruction::new(
                    Some(incremented_constant),
                    MirInstructionKind::BinaryI32 {
                        op: I32BinaryOp::Add,
                        lhs: constant_value,
                        rhs: increment,
                    },
                    EffectBundle::default(),
                ),
                MirInstruction::new(
                    Some(inner_result),
                    MirInstructionKind::Call {
                        target: CallTarget::ManagedFunction(77),
                        abi: CallAbi::Managed,
                        args: vec![refined_array, incremented_constant],
                        host_wait: None,
                    },
                    EffectBundle::default().with_safepoint(ts4::compiler::SafepointBehavior::Call),
                ),
            ],
            MirTerminator::new(
                MirTerminatorKind::Return {
                    value: Some(inner_result),
                },
                EffectBundle::default(),
            ),
        )],
    };

    let mut functions = BTreeMap::new();
    functions.insert(7, caller);
    functions.insert(42, middle);
    functions.insert(77, specialization_callee("leaf"));

    let plan = plan_mir_specializations(&functions, MirSpecializationConfig::default())
        .expect("specialization planning should succeed");
    assert_eq!(plan.specializations.len(), 2);

    let lowered =
        lower_mir_specializations(&functions, &plan).expect("specialization lowering should work");
    let middle_variant = lowered
        .variants
        .iter()
        .find(|variant| variant.cache_key.callee == 42)
        .expect("middle should receive a specialized clone");
    let leaf_variant_id = lowered
        .variants
        .iter()
        .find(|variant| variant.cache_key.callee == 77)
        .map(|variant| variant.function_id)
        .expect("leaf should receive a specialized clone");

    let nested_call_targets = middle_variant
        .function
        .blocks
        .iter()
        .flat_map(|block| &block.instructions)
        .filter_map(|instruction| match &instruction.kind {
            MirInstructionKind::Call { target, .. } => Some(target),
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(
        nested_call_targets,
        vec![&CallTarget::ManagedFunction(leaf_variant_id)]
    );
}
