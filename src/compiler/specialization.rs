use std::collections::{BTreeMap, BTreeSet};

use super::gc_lowering::lower_mir_to_lir;
use super::ir::{
    AllocationFamily, BlockId, CallAbi, CallTarget, LirFunction, MirBlock, MirFunction,
    MirInstruction, MirInstructionKind, MirTerminator, MirTerminatorKind, ValueId, ValueRefinement,
};
use super::optimizer::optimize_mir;
use super::verifier::{IrStage, IrVerificationError, verify_mir_function};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MirSpecializationConfig {
    pub max_variants_per_function: usize,
    pub max_key_arguments: usize,
}

impl Default for MirSpecializationConfig {
    fn default() -> Self {
        Self {
            max_variants_per_function: 4,
            max_key_arguments: 3,
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MirExternalSpecializationEvidence {
    values: BTreeMap<u32, BTreeMap<ValueId, BTreeSet<SpecializationEvidence>>>,
}

impl MirExternalSpecializationEvidence {
    pub fn record(&mut self, caller: u32, value: ValueId, evidence: SpecializationEvidence) {
        self.values
            .entry(caller)
            .or_default()
            .entry(value)
            .or_default()
            .insert(evidence);
    }

    fn for_caller(
        &self,
        caller: u32,
    ) -> Option<&BTreeMap<ValueId, BTreeSet<SpecializationEvidence>>> {
        self.values.get(&caller)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum SpecializationEvidence {
    I32Constant(i32),
    NonNull,
    HeapObject,
    ObjectFamily(AllocationFamily),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct SpecializationArgument {
    pub index: usize,
    pub evidence: SpecializationEvidence,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub struct MirSpecializationKey {
    pub arguments: Vec<SpecializationArgument>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MirSpecializationSite {
    pub caller: u32,
    pub caller_name: String,
    pub block: BlockId,
    pub instruction_index: usize,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MirSpecialization {
    pub callee: u32,
    pub key: MirSpecializationKey,
    pub sites: Vec<MirSpecializationSite>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct MirSpecializationSummary {
    pub call_sites_considered: usize,
    pub direct_managed_calls: usize,
    pub planned_specializations: usize,
    pub planned_sites: usize,
    pub rejected_non_managed_abi: usize,
    pub rejected_non_direct_target: usize,
    pub rejected_missing_callee: usize,
    pub rejected_environment: usize,
    pub rejected_resumable: usize,
    pub rejected_recursive: usize,
    pub rejected_no_evidence: usize,
    pub rejected_budget: usize,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MirSpecializationPlan {
    pub specializations: Vec<MirSpecialization>,
    pub summary: MirSpecializationSummary,
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct MirSpecializationCacheKey {
    pub callee: u32,
    pub key: MirSpecializationKey,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LoweredMirSpecialization {
    pub function_id: u32,
    pub cache_key: MirSpecializationCacheKey,
    pub function: MirFunction,
    pub lir: LirFunction,
    pub sites: Vec<MirSpecializationSite>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct MirSpecializationLoweringSummary {
    pub emitted_variants: usize,
    pub rewritten_sites: usize,
    pub materialized_constants: usize,
    pub materialized_refinements: usize,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MirSpecializationLowering {
    pub functions: BTreeMap<u32, MirFunction>,
    pub variants: Vec<LoweredMirSpecialization>,
    pub summary: MirSpecializationLoweringSummary,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct ValueEvidence {
    constant_i32: Option<i32>,
    refinements: BTreeSet<ValueRefinement>,
}

impl ValueEvidence {
    fn constant(value: i32) -> Self {
        Self {
            constant_i32: Some(value),
            refinements: BTreeSet::new(),
        }
    }

    fn from_refinement(refinement: ValueRefinement) -> Self {
        let mut evidence = Self::default();
        evidence.add_refinement(refinement);
        evidence
    }

    fn add_refinement(&mut self, refinement: ValueRefinement) {
        match refinement {
            ValueRefinement::NonNull => {
                self.refinements.insert(ValueRefinement::NonNull);
            }
            ValueRefinement::HeapObject => {
                self.refinements.insert(ValueRefinement::NonNull);
                self.refinements.insert(ValueRefinement::HeapObject);
            }
            ValueRefinement::ObjectFamily(family) => {
                self.refinements.insert(ValueRefinement::NonNull);
                self.refinements.insert(ValueRefinement::HeapObject);
                self.refinements
                    .insert(ValueRefinement::ObjectFamily(family));
            }
        }
    }

    fn add_specialization_evidence(&mut self, evidence: SpecializationEvidence) {
        match evidence {
            SpecializationEvidence::I32Constant(value) => match self.constant_i32 {
                Some(current) if current != value => {
                    self.constant_i32 = None;
                }
                _ => {
                    self.constant_i32 = Some(value);
                }
            },
            SpecializationEvidence::NonNull => self.add_refinement(ValueRefinement::NonNull),
            SpecializationEvidence::HeapObject => self.add_refinement(ValueRefinement::HeapObject),
            SpecializationEvidence::ObjectFamily(family) => {
                self.add_refinement(ValueRefinement::ObjectFamily(family))
            }
        }
    }

    fn merge(inputs: impl IntoIterator<Item = Self>) -> Self {
        let mut inputs = inputs.into_iter();
        let Some(first) = inputs.next() else {
            return Self::default();
        };
        let mut constant = first.constant_i32;
        let mut refinements = first.refinements;
        for evidence in inputs {
            if constant != evidence.constant_i32 {
                constant = None;
            }
            refinements = refinements
                .intersection(&evidence.refinements)
                .copied()
                .collect();
        }
        Self {
            constant_i32: constant,
            refinements,
        }
    }

    fn best_specialization_evidence(&self) -> Option<SpecializationEvidence> {
        if let Some(value) = self.constant_i32 {
            return Some(SpecializationEvidence::I32Constant(value));
        }
        for refinement in &self.refinements {
            if let ValueRefinement::ObjectFamily(family) = refinement {
                return Some(SpecializationEvidence::ObjectFamily(*family));
            }
        }
        if self.refinements.contains(&ValueRefinement::HeapObject) {
            return Some(SpecializationEvidence::HeapObject);
        }
        if self.refinements.contains(&ValueRefinement::NonNull) {
            return Some(SpecializationEvidence::NonNull);
        }
        None
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct CalleeSpecializationProfile {
    relevant_arguments: BTreeSet<usize>,
    requires_environment: bool,
    contains_resumable_state: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SpecializedArgumentMaterialization {
    Constant(i32),
    Refinement {
        refinement: ValueRefinement,
        refined_value: ValueId,
    },
}

fn specialization_error(
    stage: IrStage,
    function: impl Into<String>,
    message: impl Into<String>,
) -> IrVerificationError {
    IrVerificationError {
        stage,
        function: function.into(),
        message: message.into(),
    }
}

pub fn plan_mir_specializations(
    functions: &BTreeMap<u32, MirFunction>,
    config: MirSpecializationConfig,
) -> Result<MirSpecializationPlan, IrVerificationError> {
    plan_mir_specializations_with_evidence(
        functions,
        &MirExternalSpecializationEvidence::default(),
        config,
    )
}

pub fn plan_mir_specializations_with_evidence(
    functions: &BTreeMap<u32, MirFunction>,
    external_evidence: &MirExternalSpecializationEvidence,
    config: MirSpecializationConfig,
) -> Result<MirSpecializationPlan, IrVerificationError> {
    for function in functions.values() {
        verify_mir_function(function)?;
    }

    let mut callee_profiles = BTreeMap::new();
    for (&function_id, function) in functions {
        callee_profiles.insert(function_id, build_callee_profile(function));
    }

    let mut summary = MirSpecializationSummary::default();
    let mut specializations = Vec::<MirSpecialization>::new();
    let mut specialization_index = BTreeMap::<(u32, MirSpecializationKey), usize>::new();
    let mut variants_per_callee = BTreeMap::<u32, usize>::new();

    for (&caller_id, caller) in functions {
        let evidence = build_value_evidence(caller, external_evidence.for_caller(caller_id));
        for block in &caller.blocks {
            for (instruction_index, instruction) in block.instructions.iter().enumerate() {
                let MirInstructionKind::Call {
                    target, abi, args, ..
                } = &instruction.kind
                else {
                    continue;
                };
                summary.call_sites_considered += 1;

                if *abi != CallAbi::Managed {
                    summary.rejected_non_managed_abi += 1;
                    continue;
                }
                summary.direct_managed_calls += 1;

                let CallTarget::ManagedFunction(callee_id) = target else {
                    summary.rejected_non_direct_target += 1;
                    continue;
                };

                if *callee_id == caller_id {
                    summary.rejected_recursive += 1;
                    continue;
                }

                let Some(callee) = functions.get(callee_id) else {
                    summary.rejected_missing_callee += 1;
                    continue;
                };
                let profile = &callee_profiles[callee_id];
                if profile.requires_environment
                    || callee.environment.requires_materialized_environment()
                {
                    summary.rejected_environment += 1;
                    continue;
                }
                if profile.contains_resumable_state {
                    summary.rejected_resumable += 1;
                    continue;
                }

                let Some(key) = build_specialization_key(profile, args, &evidence, config) else {
                    summary.rejected_no_evidence += 1;
                    continue;
                };

                let dedupe_key = (*callee_id, key.clone());
                let site = MirSpecializationSite {
                    caller: caller_id,
                    caller_name: caller.name.clone(),
                    block: block.id,
                    instruction_index,
                };

                if let Some(existing) = specialization_index.get(&dedupe_key).copied() {
                    specializations[existing].sites.push(site);
                    summary.planned_sites += 1;
                    continue;
                }

                let variant_count = variants_per_callee.entry(*callee_id).or_default();
                if *variant_count >= config.max_variants_per_function {
                    summary.rejected_budget += 1;
                    continue;
                }
                *variant_count += 1;

                specialization_index.insert(dedupe_key, specializations.len());
                specializations.push(MirSpecialization {
                    callee: *callee_id,
                    key,
                    sites: vec![site],
                });
                summary.planned_specializations += 1;
                summary.planned_sites += 1;
            }
        }
    }

    Ok(MirSpecializationPlan {
        specializations,
        summary,
    })
}

pub fn lower_mir_specializations(
    functions: &BTreeMap<u32, MirFunction>,
    plan: &MirSpecializationPlan,
) -> Result<MirSpecializationLowering, IrVerificationError> {
    for function in functions.values() {
        verify_mir_function(function)?;
    }

    let mut lowered_functions = functions.clone();
    let mut ordered_specializations = plan.specializations.clone();
    ordered_specializations.sort_by(|lhs, rhs| {
        lhs.callee
            .cmp(&rhs.callee)
            .then_with(|| lhs.key.cmp(&rhs.key))
            .then_with(|| lhs.sites.len().cmp(&rhs.sites.len()))
    });

    let mut next_function_id = next_specialized_function_id(functions)?;
    let mut variant_ids = BTreeMap::<MirSpecializationCacheKey, u32>::new();
    for specialization in &ordered_specializations {
        let cache_key = MirSpecializationCacheKey {
            callee: specialization.callee,
            key: specialization.key.clone(),
        };
        variant_ids.insert(
            cache_key,
            allocate_specialized_function_id(&mut next_function_id)?,
        );
    }

    let rewritten_sites = rewrite_specialized_call_sites(
        &mut lowered_functions,
        &ordered_specializations,
        &variant_ids,
    )?;

    let mut summary = MirSpecializationLoweringSummary {
        emitted_variants: ordered_specializations.len(),
        rewritten_sites,
        ..MirSpecializationLoweringSummary::default()
    };
    let mut variants = Vec::with_capacity(ordered_specializations.len());

    for specialization in ordered_specializations {
        let cache_key = MirSpecializationCacheKey {
            callee: specialization.callee,
            key: specialization.key.clone(),
        };
        let function_id = *variant_ids
            .get(&cache_key)
            .expect("variant ids should exist for every ordered specialization");
        let canonical_callee = lowered_functions
            .get(&specialization.callee)
            .ok_or_else(|| {
                specialization_error(
                    IrStage::Mir,
                    "<specialization>",
                    format!(
                        "specialization lowering references missing callee {}",
                        specialization.callee
                    ),
                )
            })?;
        let specialized = specialize_function(
            canonical_callee,
            &specialization.key,
            specialization_function_name(&canonical_callee.name, &specialization.key),
            &mut summary,
        )?;
        let optimized = optimize_mir(&specialized)?.function;
        let lir = lower_mir_to_lir(&optimized)?;
        lowered_functions.insert(function_id, optimized.clone());
        variants.push(LoweredMirSpecialization {
            function_id,
            cache_key,
            function: optimized,
            lir,
            sites: sorted_specialization_sites(&specialization.sites),
        });
    }

    for function in lowered_functions.values() {
        verify_mir_function(function)?;
    }

    Ok(MirSpecializationLowering {
        functions: lowered_functions,
        variants,
        summary,
    })
}

fn build_specialization_key(
    profile: &CalleeSpecializationProfile,
    args: &[ValueId],
    evidence: &BTreeMap<ValueId, ValueEvidence>,
    config: MirSpecializationConfig,
) -> Option<MirSpecializationKey> {
    let mut arguments = Vec::new();
    for &argument_index in &profile.relevant_arguments {
        let Some(value) = args.get(argument_index).copied() else {
            continue;
        };
        let Some(site_evidence) = evidence
            .get(&value)
            .and_then(ValueEvidence::best_specialization_evidence)
        else {
            continue;
        };
        arguments.push(SpecializationArgument {
            index: argument_index,
            evidence: site_evidence,
        });
    }

    if arguments.is_empty() || arguments.len() > config.max_key_arguments {
        return None;
    }

    Some(MirSpecializationKey { arguments })
}

fn build_callee_profile(function: &MirFunction) -> CalleeSpecializationProfile {
    let definitions = collect_value_definitions(function);
    let mut origin_cache = BTreeMap::new();
    let mut relevant_arguments = BTreeSet::new();

    for block in &function.blocks {
        for instruction in &block.instructions {
            match &instruction.kind {
                MirInstructionKind::RefineValue { value, .. } => {
                    relevant_arguments.extend(argument_origins(
                        *value,
                        &definitions,
                        &mut origin_cache,
                        &mut BTreeSet::new(),
                    ));
                }
                MirInstructionKind::CheckBounds { index, length } => {
                    relevant_arguments.extend(argument_origins(
                        *index,
                        &definitions,
                        &mut origin_cache,
                        &mut BTreeSet::new(),
                    ));
                    relevant_arguments.extend(argument_origins(
                        *length,
                        &definitions,
                        &mut origin_cache,
                        &mut BTreeSet::new(),
                    ));
                }
                MirInstructionKind::BinaryI32 { lhs, rhs, .. } => {
                    relevant_arguments.extend(argument_origins(
                        *lhs,
                        &definitions,
                        &mut origin_cache,
                        &mut BTreeSet::new(),
                    ));
                    relevant_arguments.extend(argument_origins(
                        *rhs,
                        &definitions,
                        &mut origin_cache,
                        &mut BTreeSet::new(),
                    ));
                }
                _ => {}
            }
        }

        if let MirTerminatorKind::Branch { condition, .. } = block.terminator.kind {
            relevant_arguments.extend(argument_origins(
                condition,
                &definitions,
                &mut origin_cache,
                &mut BTreeSet::new(),
            ));
        }
    }

    CalleeSpecializationProfile {
        relevant_arguments,
        requires_environment: function.environment.requires_materialized_environment(),
        contains_resumable_state: function
            .blocks
            .iter()
            .flat_map(|block| block.instructions.iter())
            .any(|instruction| {
                matches!(
                    instruction.kind,
                    MirInstructionKind::CreateAsyncActivation { .. }
                        | MirInstructionKind::CreateGeneratorObject { .. }
                        | MirInstructionKind::Await { .. }
                        | MirInstructionKind::Yield { .. }
                )
            }),
    }
}

fn build_value_evidence(
    function: &MirFunction,
    external_evidence: Option<&BTreeMap<ValueId, BTreeSet<SpecializationEvidence>>>,
) -> BTreeMap<ValueId, ValueEvidence> {
    let definitions = collect_value_definitions(function);
    let mut evidence = BTreeMap::new();
    for &value in definitions.keys() {
        infer_value_evidence(value, &definitions, &mut evidence, &mut BTreeSet::new());
    }
    if let Some(external_evidence) = external_evidence {
        for (&value, facts) in external_evidence {
            let entry = evidence.entry(value).or_default();
            for fact in facts {
                entry.add_specialization_evidence(*fact);
            }
        }
    }
    evidence
}

fn collect_value_definitions<'a>(
    function: &'a MirFunction,
) -> BTreeMap<ValueId, &'a MirInstructionKind> {
    let mut definitions = BTreeMap::new();
    for block in &function.blocks {
        for instruction in &block.instructions {
            if let Some(result) = instruction.result {
                definitions.insert(result, &instruction.kind);
            }
        }
    }
    definitions
}

fn infer_value_evidence<'a>(
    value: ValueId,
    definitions: &BTreeMap<ValueId, &'a MirInstructionKind>,
    evidence: &mut BTreeMap<ValueId, ValueEvidence>,
    visiting: &mut BTreeSet<ValueId>,
) -> ValueEvidence {
    if let Some(existing) = evidence.get(&value) {
        return existing.clone();
    }
    if !visiting.insert(value) {
        return ValueEvidence::default();
    }

    let inferred = match definitions.get(&value) {
        Some(MirInstructionKind::ConstantI32(constant)) => ValueEvidence::constant(*constant),
        Some(MirInstructionKind::BinaryI32 { op, lhs, rhs }) => {
            let lhs = infer_value_evidence(*lhs, definitions, evidence, visiting);
            let rhs = infer_value_evidence(*rhs, definitions, evidence, visiting);
            match (lhs.constant_i32, rhs.constant_i32) {
                (Some(lhs), Some(rhs)) => ValueEvidence::constant(op.evaluate(lhs, rhs)),
                _ => ValueEvidence::default(),
            }
        }
        Some(MirInstructionKind::RefineValue {
            value: source,
            refinement,
        }) => {
            let mut inferred = infer_value_evidence(*source, definitions, evidence, visiting);
            inferred.add_refinement(*refinement);
            inferred
        }
        Some(MirInstructionKind::MergeValue { inputs }) => ValueEvidence::merge(
            inputs
                .iter()
                .map(|(_, input)| infer_value_evidence(*input, definitions, evidence, visiting)),
        ),
        Some(MirInstructionKind::Allocate { family, .. }) => {
            ValueEvidence::from_refinement(ValueRefinement::ObjectFamily(*family))
        }
        Some(MirInstructionKind::MaterializeEnvironment { .. }) => ValueEvidence::from_refinement(
            ValueRefinement::ObjectFamily(AllocationFamily::Environment),
        ),
        Some(MirInstructionKind::CreateClosure { .. }) => ValueEvidence::from_refinement(
            ValueRefinement::ObjectFamily(AllocationFamily::Callable),
        ),
        Some(MirInstructionKind::CreateAsyncActivation { .. }) => ValueEvidence::from_refinement(
            ValueRefinement::ObjectFamily(AllocationFamily::AsyncActivation),
        ),
        Some(MirInstructionKind::CreateGeneratorObject { .. }) => ValueEvidence::from_refinement(
            ValueRefinement::ObjectFamily(AllocationFamily::GeneratorObject),
        ),
        _ => ValueEvidence::default(),
    };

    visiting.remove(&value);
    evidence.insert(value, inferred.clone());
    inferred
}

fn argument_origins<'a>(
    value: ValueId,
    definitions: &BTreeMap<ValueId, &'a MirInstructionKind>,
    cache: &mut BTreeMap<ValueId, BTreeSet<usize>>,
    visiting: &mut BTreeSet<ValueId>,
) -> BTreeSet<usize> {
    if let Some(existing) = cache.get(&value) {
        return existing.clone();
    }
    if !visiting.insert(value) {
        return BTreeSet::new();
    }

    let origins = match definitions.get(&value) {
        Some(MirInstructionKind::LoadArgument { index }) => BTreeSet::from([*index]),
        Some(MirInstructionKind::RefineValue { value, .. }) => {
            argument_origins(*value, definitions, cache, visiting)
        }
        Some(MirInstructionKind::MergeValue { inputs }) => {
            let mut merged = BTreeSet::new();
            for (_, input) in inputs {
                merged.extend(argument_origins(*input, definitions, cache, visiting));
            }
            merged
        }
        Some(MirInstructionKind::BinaryI32 { lhs, rhs, .. }) => {
            let mut merged = argument_origins(*lhs, definitions, cache, visiting);
            merged.extend(argument_origins(*rhs, definitions, cache, visiting));
            merged
        }
        _ => BTreeSet::new(),
    };

    visiting.remove(&value);
    cache.insert(value, origins.clone());
    origins
}

fn rewrite_specialized_call_sites(
    functions: &mut BTreeMap<u32, MirFunction>,
    specializations: &[MirSpecialization],
    variant_ids: &BTreeMap<MirSpecializationCacheKey, u32>,
) -> Result<usize, IrVerificationError> {
    let mut rewritten_sites = 0usize;
    for specialization in specializations {
        let cache_key = MirSpecializationCacheKey {
            callee: specialization.callee,
            key: specialization.key.clone(),
        };
        let specialized_function_id = *variant_ids.get(&cache_key).ok_or_else(|| {
            specialization_error(
                IrStage::Mir,
                "<specialization>",
                format!(
                    "specialization lowering is missing a function id for callee {}",
                    specialization.callee
                ),
            )
        })?;
        for site in &specialization.sites {
            let caller = functions.get_mut(&site.caller).ok_or_else(|| {
                specialization_error(
                    IrStage::Mir,
                    "<specialization>",
                    format!(
                        "specialization lowering references missing caller {}",
                        site.caller
                    ),
                )
            })?;
            let block = caller
                .blocks
                .iter_mut()
                .find(|block| block.id == site.block)
                .ok_or_else(|| {
                    specialization_error(
                        IrStage::Mir,
                        &caller.name,
                        format!(
                            "specialization lowering references missing block {} in caller {}",
                            site.block.raw(),
                            site.caller
                        ),
                    )
                })?;
            let instruction = block
                .instructions
                .get_mut(site.instruction_index)
                .ok_or_else(|| {
                    specialization_error(
                        IrStage::Mir,
                        &caller.name,
                        format!(
                            "specialization lowering references missing instruction {} in block {}",
                            site.instruction_index,
                            site.block.raw()
                        ),
                    )
                })?;
            let MirInstructionKind::Call { target, abi, .. } = &mut instruction.kind else {
                return Err(specialization_error(
                    IrStage::Mir,
                    &caller.name,
                    format!(
                        "specialization lowering expected a call in block {} instruction {}",
                        site.block.raw(),
                        site.instruction_index
                    ),
                ));
            };
            if *abi != CallAbi::Managed {
                return Err(specialization_error(
                    IrStage::Mir,
                    &caller.name,
                    format!(
                        "specialization lowering expected a managed call in block {} instruction {}",
                        site.block.raw(),
                        site.instruction_index
                    ),
                ));
            }
            match target {
                CallTarget::ManagedFunction(function_id)
                    if *function_id == specialization.callee =>
                {
                    *target = CallTarget::ManagedFunction(specialized_function_id);
                }
                CallTarget::ManagedFunction(function_id) => {
                    return Err(specialization_error(
                        IrStage::Mir,
                        &caller.name,
                        format!(
                            "specialization lowering expected callee {} in block {} instruction {}, found {}",
                            specialization.callee,
                            site.block.raw(),
                            site.instruction_index,
                            function_id
                        ),
                    ));
                }
                _ => {
                    return Err(specialization_error(
                        IrStage::Mir,
                        &caller.name,
                        format!(
                            "specialization lowering expected a direct managed callee in block {} instruction {}",
                            site.block.raw(),
                            site.instruction_index
                        ),
                    ));
                }
            }
            rewritten_sites += 1;
        }
    }
    Ok(rewritten_sites)
}

fn specialize_function(
    function: &MirFunction,
    key: &MirSpecializationKey,
    name: String,
    summary: &mut MirSpecializationLoweringSummary,
) -> Result<MirFunction, IrVerificationError> {
    let mut next_value_id = next_specialized_value_id(function)?;
    let materializations =
        collect_specialized_argument_materializations(function, key, &mut next_value_id)?;
    let aliases = materializations
        .iter()
        .filter_map(|(&value, materialization)| match materialization {
            SpecializedArgumentMaterialization::Constant(_) => None,
            SpecializedArgumentMaterialization::Refinement { refined_value, .. } => {
                Some((value, *refined_value))
            }
        })
        .collect::<BTreeMap<_, _>>();

    let mut blocks = Vec::with_capacity(function.blocks.len());
    for block in &function.blocks {
        let mut instructions = Vec::with_capacity(block.instructions.len());
        for instruction in &block.instructions {
            match (
                instruction.result,
                &instruction.kind,
                instruction.debug_site.clone(),
            ) {
                (Some(result), MirInstructionKind::LoadArgument { .. }, debug_site)
                    if materializations.contains_key(&result) =>
                {
                    match materializations[&result] {
                        SpecializedArgumentMaterialization::Constant(value) => {
                            let mut specialized = MirInstruction::new(
                                Some(result),
                                MirInstructionKind::ConstantI32(value),
                                instruction.effects,
                            );
                            if let Some(debug_site) = debug_site {
                                specialized = specialized.with_debug_site(debug_site);
                            }
                            instructions.push(specialized);
                            summary.materialized_constants += 1;
                        }
                        SpecializedArgumentMaterialization::Refinement {
                            refinement,
                            refined_value,
                        } => {
                            instructions.push(instruction.clone());
                            let mut specialized = MirInstruction::new(
                                Some(refined_value),
                                MirInstructionKind::RefineValue {
                                    value: result,
                                    refinement,
                                },
                                instruction.effects,
                            );
                            if let Some(debug_site) = debug_site {
                                specialized = specialized.with_debug_site(debug_site);
                            }
                            instructions.push(specialized);
                            summary.materialized_refinements += 1;
                        }
                    }
                }
                _ => instructions.push(remap_instruction_aliases(instruction, &aliases)),
            }
        }
        blocks.push(MirBlock::new(
            block.id,
            instructions,
            remap_terminator_aliases(&block.terminator, &aliases),
        ));
    }

    let specialized = MirFunction {
        name,
        entry: function.entry,
        environment: function.environment.clone(),
        blocks,
    };
    verify_mir_function(&specialized)?;
    Ok(specialized)
}

fn collect_specialized_argument_materializations(
    function: &MirFunction,
    key: &MirSpecializationKey,
    next_value_id: &mut u32,
) -> Result<BTreeMap<ValueId, SpecializedArgumentMaterialization>, IrVerificationError> {
    let evidence_by_argument = key
        .arguments
        .iter()
        .map(|argument| (argument.index, argument.evidence))
        .collect::<BTreeMap<_, _>>();
    let mut materializations = BTreeMap::new();
    for block in &function.blocks {
        for instruction in &block.instructions {
            let (Some(result), MirInstructionKind::LoadArgument { index }) =
                (instruction.result, &instruction.kind)
            else {
                continue;
            };
            let Some(evidence) = evidence_by_argument.get(index).copied() else {
                continue;
            };
            let materialization = match evidence {
                SpecializationEvidence::I32Constant(value) => {
                    SpecializedArgumentMaterialization::Constant(value)
                }
                SpecializationEvidence::NonNull => SpecializedArgumentMaterialization::Refinement {
                    refinement: ValueRefinement::NonNull,
                    refined_value: allocate_specialized_value_id(next_value_id, &function.name)?,
                },
                SpecializationEvidence::HeapObject => {
                    SpecializedArgumentMaterialization::Refinement {
                        refinement: ValueRefinement::HeapObject,
                        refined_value: allocate_specialized_value_id(
                            next_value_id,
                            &function.name,
                        )?,
                    }
                }
                SpecializationEvidence::ObjectFamily(family) => {
                    SpecializedArgumentMaterialization::Refinement {
                        refinement: ValueRefinement::ObjectFamily(family),
                        refined_value: allocate_specialized_value_id(
                            next_value_id,
                            &function.name,
                        )?,
                    }
                }
            };
            materializations.insert(result, materialization);
        }
    }
    Ok(materializations)
}

fn sorted_specialization_sites(sites: &[MirSpecializationSite]) -> Vec<MirSpecializationSite> {
    let mut sites = sites.to_vec();
    sites.sort_by(|lhs, rhs| {
        lhs.caller
            .cmp(&rhs.caller)
            .then_with(|| lhs.block.cmp(&rhs.block))
            .then_with(|| lhs.instruction_index.cmp(&rhs.instruction_index))
            .then_with(|| lhs.caller_name.cmp(&rhs.caller_name))
    });
    sites
}

fn specialization_function_name(base: &str, key: &MirSpecializationKey) -> String {
    let suffix = key
        .arguments
        .iter()
        .map(|argument| {
            format!(
                "a{}_{}",
                argument.index,
                specialization_evidence_suffix(argument.evidence)
            )
        })
        .collect::<Vec<_>>()
        .join("_");
    format!("{base}$spec${suffix}")
}

fn specialization_evidence_suffix(evidence: SpecializationEvidence) -> String {
    match evidence {
        SpecializationEvidence::I32Constant(value) if value < 0 => {
            format!("const_neg_{}", value.unsigned_abs())
        }
        SpecializationEvidence::I32Constant(value) => format!("const_{value}"),
        SpecializationEvidence::NonNull => "nonnull".to_string(),
        SpecializationEvidence::HeapObject => "heap_object".to_string(),
        SpecializationEvidence::ObjectFamily(family) => {
            format!("family_{}", allocation_family_name(family))
        }
    }
}

fn allocation_family_name(family: AllocationFamily) -> &'static str {
    match family {
        AllocationFamily::Object => "object",
        AllocationFamily::Array => "array",
        AllocationFamily::Environment => "environment",
        AllocationFamily::Callable => "callable",
        AllocationFamily::GeneratorObject => "generator_object",
        AllocationFamily::Promise => "promise",
        AllocationFamily::AsyncActivation => "async_activation",
    }
}

fn next_specialized_function_id(
    functions: &BTreeMap<u32, MirFunction>,
) -> Result<u32, IrVerificationError> {
    let max_function_id = functions.keys().copied().max().unwrap_or(0);
    max_function_id.checked_add(1).ok_or_else(|| {
        specialization_error(
            IrStage::Mir,
            "<specialization>",
            "cannot synthesize a specialized function id beyond u32::MAX",
        )
    })
}

fn allocate_specialized_function_id(
    next_function_id: &mut u32,
) -> Result<u32, IrVerificationError> {
    let function_id = *next_function_id;
    *next_function_id = next_function_id.checked_add(1).ok_or_else(|| {
        specialization_error(
            IrStage::Mir,
            "<specialization>",
            "cannot synthesize a specialized function id beyond u32::MAX",
        )
    })?;
    Ok(function_id)
}

fn next_specialized_value_id(function: &MirFunction) -> Result<u32, IrVerificationError> {
    let max_value = function
        .blocks
        .iter()
        .flat_map(|block| &block.instructions)
        .filter_map(|instruction| instruction.result)
        .map(ValueId::raw)
        .max()
        .unwrap_or(0);
    max_value.checked_add(1).ok_or_else(|| {
        specialization_error(
            IrStage::Mir,
            &function.name,
            "cannot synthesize a specialized value id beyond u32::MAX",
        )
    })
}

fn allocate_specialized_value_id(
    next_value_id: &mut u32,
    function_name: &str,
) -> Result<ValueId, IrVerificationError> {
    let value = *next_value_id;
    *next_value_id = next_value_id.checked_add(1).ok_or_else(|| {
        specialization_error(
            IrStage::Mir,
            function_name,
            "cannot synthesize a specialized value id beyond u32::MAX",
        )
    })?;
    Ok(ValueId::new(value))
}

fn remap_instruction_aliases(
    instruction: &MirInstruction,
    aliases: &BTreeMap<ValueId, ValueId>,
) -> MirInstruction {
    let mut remapped = MirInstruction::new(
        instruction.result,
        remap_instruction_kind_aliases(&instruction.kind, aliases),
        instruction.effects,
    );
    if let Some(debug_site) = instruction.debug_site.clone() {
        remapped = remapped.with_debug_site(debug_site);
    }
    remapped
}

fn remap_instruction_kind_aliases(
    kind: &MirInstructionKind,
    aliases: &BTreeMap<ValueId, ValueId>,
) -> MirInstructionKind {
    match kind {
        MirInstructionKind::LoadArgument { index } => {
            MirInstructionKind::LoadArgument { index: *index }
        }
        MirInstructionKind::ConstantI32(value) => MirInstructionKind::ConstantI32(*value),
        MirInstructionKind::ConstantF64(value_bits) => MirInstructionKind::ConstantF64(*value_bits),
        MirInstructionKind::BinaryI32 { op, lhs, rhs } => MirInstructionKind::BinaryI32 {
            op: *op,
            lhs: resolve_alias(*lhs, aliases),
            rhs: resolve_alias(*rhs, aliases),
        },
        MirInstructionKind::BinaryF64 { op, lhs, rhs } => MirInstructionKind::BinaryF64 {
            op: *op,
            lhs: resolve_alias(*lhs, aliases),
            rhs: resolve_alias(*rhs, aliases),
        },
        MirInstructionKind::CompareF64 { op, lhs, rhs } => MirInstructionKind::CompareF64 {
            op: *op,
            lhs: resolve_alias(*lhs, aliases),
            rhs: resolve_alias(*rhs, aliases),
        },
        MirInstructionKind::NegF64 { value } => MirInstructionKind::NegF64 {
            value: resolve_alias(*value, aliases),
        },
        MirInstructionKind::TruthyF64 { value } => MirInstructionKind::TruthyF64 {
            value: resolve_alias(*value, aliases),
        },
        MirInstructionKind::ToInt32F64 { value } => MirInstructionKind::ToInt32F64 {
            value: resolve_alias(*value, aliases),
        },
        MirInstructionKind::I32ToF64 { value } => MirInstructionKind::I32ToF64 {
            value: resolve_alias(*value, aliases),
        },
        MirInstructionKind::U32ToF64 { value } => MirInstructionKind::U32ToF64 {
            value: resolve_alias(*value, aliases),
        },
        MirInstructionKind::RefineValue { value, refinement } => MirInstructionKind::RefineValue {
            value: resolve_alias(*value, aliases),
            refinement: *refinement,
        },
        MirInstructionKind::RefineCallTarget { value, target } => {
            MirInstructionKind::RefineCallTarget {
                value: resolve_alias(*value, aliases),
                target: *target,
            }
        }
        MirInstructionKind::CheckBounds { index, length } => MirInstructionKind::CheckBounds {
            index: resolve_alias(*index, aliases),
            length: resolve_alias(*length, aliases),
        },
        MirInstructionKind::MergeValue { inputs } => MirInstructionKind::MergeValue {
            inputs: inputs
                .iter()
                .map(|(block, value)| (*block, resolve_alias(*value, aliases)))
                .collect(),
        },
        MirInstructionKind::MaterializeEnvironment { shape_id } => {
            MirInstructionKind::MaterializeEnvironment {
                shape_id: *shape_id,
            }
        }
        MirInstructionKind::LoadLocation { base, location } => MirInstructionKind::LoadLocation {
            base: resolve_alias(*base, aliases),
            location: *location,
        },
        MirInstructionKind::StoreLocation {
            base,
            location,
            value,
            edge_kind,
        } => MirInstructionKind::StoreLocation {
            base: resolve_alias(*base, aliases),
            location: *location,
            value: resolve_alias(*value, aliases),
            edge_kind: *edge_kind,
        },
        MirInstructionKind::Allocate { site, family } => MirInstructionKind::Allocate {
            site: *site,
            family: *family,
        },
        MirInstructionKind::CreateClosure {
            site,
            metadata,
            environment,
            realm,
            home_object,
        } => MirInstructionKind::CreateClosure {
            site: *site,
            metadata: *metadata,
            environment: environment.map(|value| resolve_alias(value, aliases)),
            realm: resolve_alias(*realm, aliases),
            home_object: home_object.map(|value| resolve_alias(value, aliases)),
        },
        MirInstructionKind::CreateAsyncActivation {
            site,
            metadata,
            environment,
            result_promise,
            realm,
            receiver,
            initial_resume_point,
        } => MirInstructionKind::CreateAsyncActivation {
            site: *site,
            metadata: *metadata,
            environment: environment.map(|value| resolve_alias(value, aliases)),
            result_promise: resolve_alias(*result_promise, aliases),
            realm: resolve_alias(*realm, aliases),
            receiver: resolve_alias(*receiver, aliases),
            initial_resume_point: *initial_resume_point,
        },
        MirInstructionKind::CreateGeneratorObject {
            site,
            metadata,
            environment,
            realm,
            receiver,
            initial_resume_point,
        } => MirInstructionKind::CreateGeneratorObject {
            site: *site,
            metadata: *metadata,
            environment: environment.map(|value| resolve_alias(value, aliases)),
            realm: resolve_alias(*realm, aliases),
            receiver: resolve_alias(*receiver, aliases),
            initial_resume_point: *initial_resume_point,
        },
        MirInstructionKind::Await {
            activation,
            awaited,
            resume_point,
        } => MirInstructionKind::Await {
            activation: resolve_alias(*activation, aliases),
            awaited: resolve_alias(*awaited, aliases),
            resume_point: *resume_point,
        },
        MirInstructionKind::Yield {
            generator,
            value,
            resume_point,
        } => MirInstructionKind::Yield {
            generator: resolve_alias(*generator, aliases),
            value: resolve_alias(*value, aliases),
            resume_point: *resume_point,
        },
        MirInstructionKind::Call {
            target,
            abi,
            args,
            host_wait,
        } => MirInstructionKind::Call {
            target: match target {
                CallTarget::ManagedFunction(function_id) => {
                    CallTarget::ManagedFunction(*function_id)
                }
                CallTarget::RuntimeHelper(helper_id) => CallTarget::RuntimeHelper(*helper_id),
                CallTarget::JitFragment(fragment_id) => CallTarget::JitFragment(*fragment_id),
                CallTarget::ForeignFunction(function_id) => {
                    CallTarget::ForeignFunction(*function_id)
                }
                CallTarget::Indirect(value) => CallTarget::Indirect(resolve_alias(*value, aliases)),
            },
            abi: *abi,
            args: args
                .iter()
                .map(|value| resolve_alias(*value, aliases))
                .collect(),
            host_wait: *host_wait,
        },
    }
}

fn remap_terminator_aliases(
    terminator: &MirTerminator,
    aliases: &BTreeMap<ValueId, ValueId>,
) -> MirTerminator {
    let mut remapped = MirTerminator::new(
        match terminator.kind {
            MirTerminatorKind::Jump {
                target,
                is_loop_backedge,
            } => MirTerminatorKind::Jump {
                target,
                is_loop_backedge,
            },
            MirTerminatorKind::Branch {
                condition,
                then_target,
                else_target,
            } => MirTerminatorKind::Branch {
                condition: resolve_alias(condition, aliases),
                then_target,
                else_target,
            },
            MirTerminatorKind::Return { value } => MirTerminatorKind::Return {
                value: value.map(|value| resolve_alias(value, aliases)),
            },
            MirTerminatorKind::Throw { value } => MirTerminatorKind::Throw {
                value: resolve_alias(value, aliases),
            },
        },
        terminator.effects,
    );
    if let Some(debug_site) = terminator.debug_site.clone() {
        remapped = remapped.with_debug_site(debug_site);
    }
    remapped
}

fn resolve_alias(mut value: ValueId, aliases: &BTreeMap<ValueId, ValueId>) -> ValueId {
    let mut visited = BTreeSet::new();
    while let Some(next) = aliases.get(&value).copied() {
        if !visited.insert(value) {
            break;
        }
        value = next;
    }
    value
}
