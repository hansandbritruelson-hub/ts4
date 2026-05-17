use std::collections::{BTreeMap, BTreeSet};

use super::ir::{
    AllocationFamily, CallTarget, MirFunction, MirInstructionKind, MirTerminatorKind, ValueId,
};
use super::verifier::{IrVerificationError, verify_mir_function};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EscapeCandidateKind {
    MaterializedEnvironment,
    Allocation(AllocationFamily),
    Closure,
    AsyncActivation,
    GeneratorObject,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum EscapeReason {
    Returned,
    Thrown,
    PassedToCall,
    UsedAsIndirectCallee,
    AwaitActivation,
    AwaitOperand,
    YieldGenerator,
    YieldValue,
    StoredIntoUnknownBase,
    LoadedFromAggregate(ValueId),
    ReachableFrom(ValueId),
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct MirEscapeAnalysisSummary {
    pub candidates: usize,
    pub escaping: usize,
    pub non_escaping: usize,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MirEscapeCandidate {
    pub kind: EscapeCandidateKind,
    pub escapes: bool,
    pub reasons: BTreeSet<EscapeReason>,
    pub retains: BTreeSet<ValueId>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MirEscapeAnalysis {
    pub summary: MirEscapeAnalysisSummary,
    pub candidates: BTreeMap<ValueId, MirEscapeCandidate>,
}

impl MirEscapeAnalysis {
    pub fn candidate(&self, value: ValueId) -> Option<&MirEscapeCandidate> {
        self.candidates.get(&value)
    }

    pub fn is_non_escaping(&self, value: ValueId) -> bool {
        self.candidate(value)
            .map(|candidate| !candidate.escapes)
            .unwrap_or(false)
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct CandidateAliasSet {
    pub(crate) candidates: BTreeSet<ValueId>,
    pub(crate) may_alias_external_heap: bool,
}

impl CandidateAliasSet {
    fn candidate(value: ValueId) -> Self {
        Self {
            candidates: BTreeSet::from([value]),
            may_alias_external_heap: false,
        }
    }

    fn external_heap() -> Self {
        Self {
            candidates: BTreeSet::new(),
            may_alias_external_heap: true,
        }
    }

    fn union_in_place(&mut self, other: &Self) -> bool {
        let prior_len = self.candidates.len();
        self.candidates.extend(other.candidates.iter().copied());
        let mut changed = self.candidates.len() != prior_len;
        if other.may_alias_external_heap && !self.may_alias_external_heap {
            self.may_alias_external_heap = true;
            changed = true;
        }
        changed
    }
}

pub fn analyze_mir_escapes(
    function: &MirFunction,
) -> Result<MirEscapeAnalysis, IrVerificationError> {
    verify_mir_function(function)?;

    let aliases = collect_candidate_aliases(function);
    let mut analysis = MirEscapeAnalysis {
        summary: MirEscapeAnalysisSummary {
            candidates: 0,
            escaping: 0,
            non_escaping: 0,
        },
        candidates: collect_escape_candidates(function),
    };
    let mut loaded_bases = BTreeSet::new();
    let mut worklist = Vec::new();

    for block in &function.blocks {
        for instruction in &block.instructions {
            match &instruction.kind {
                MirInstructionKind::LoadLocation { base, .. } => {
                    if let Some(base_alias) = aliases.get(base) {
                        loaded_bases.extend(base_alias.candidates.iter().copied());
                    }
                }
                MirInstructionKind::StoreLocation { base, value, .. } => {
                    let base_alias = aliases.get(base).cloned().unwrap_or_default();
                    let value_alias = aliases.get(value).cloned().unwrap_or_default();
                    for owner in &base_alias.candidates {
                        add_retained_candidates(&mut analysis, *owner, &value_alias.candidates);
                    }
                    if base_alias.may_alias_external_heap || base_alias.candidates.is_empty() {
                        record_alias_reason(
                            &mut analysis,
                            &mut worklist,
                            &value_alias,
                            EscapeReason::StoredIntoUnknownBase,
                        );
                    }
                }
                MirInstructionKind::CreateClosure {
                    environment,
                    realm,
                    home_object,
                    ..
                } => {
                    let closure = instruction
                        .result
                        .expect("verified MIR closure creation defines a result");
                    add_alias_edge(&mut analysis, &aliases, closure, *environment);
                    add_alias_edge(&mut analysis, &aliases, closure, Some(*realm));
                    add_alias_edge(&mut analysis, &aliases, closure, *home_object);
                }
                MirInstructionKind::CreateAsyncActivation {
                    environment,
                    result_promise,
                    realm,
                    receiver,
                    ..
                } => {
                    let activation = instruction
                        .result
                        .expect("verified MIR async activation creation defines a result");
                    add_alias_edge(&mut analysis, &aliases, activation, *environment);
                    add_alias_edge(&mut analysis, &aliases, activation, Some(*result_promise));
                    add_alias_edge(&mut analysis, &aliases, activation, Some(*realm));
                    add_alias_edge(&mut analysis, &aliases, activation, Some(*receiver));
                }
                MirInstructionKind::CreateGeneratorObject {
                    environment,
                    realm,
                    receiver,
                    ..
                } => {
                    let generator = instruction
                        .result
                        .expect("verified MIR generator creation defines a result");
                    add_alias_edge(&mut analysis, &aliases, generator, *environment);
                    add_alias_edge(&mut analysis, &aliases, generator, Some(*realm));
                    add_alias_edge(&mut analysis, &aliases, generator, Some(*receiver));
                }
                MirInstructionKind::Await {
                    activation,
                    awaited,
                    ..
                } => {
                    record_value_reason(
                        &mut analysis,
                        &mut worklist,
                        &aliases,
                        *activation,
                        EscapeReason::AwaitActivation,
                    );
                    record_value_reason(
                        &mut analysis,
                        &mut worklist,
                        &aliases,
                        *awaited,
                        EscapeReason::AwaitOperand,
                    );
                }
                MirInstructionKind::Yield {
                    generator, value, ..
                } => {
                    record_value_reason(
                        &mut analysis,
                        &mut worklist,
                        &aliases,
                        *generator,
                        EscapeReason::YieldGenerator,
                    );
                    record_value_reason(
                        &mut analysis,
                        &mut worklist,
                        &aliases,
                        *value,
                        EscapeReason::YieldValue,
                    );
                }
                MirInstructionKind::Call { target, args, .. } => {
                    if let CallTarget::Indirect(value) = target {
                        record_value_reason(
                            &mut analysis,
                            &mut worklist,
                            &aliases,
                            *value,
                            EscapeReason::UsedAsIndirectCallee,
                        );
                    }
                    for argument in args {
                        record_value_reason(
                            &mut analysis,
                            &mut worklist,
                            &aliases,
                            *argument,
                            EscapeReason::PassedToCall,
                        );
                    }
                }
                MirInstructionKind::LoadArgument { .. }
                | MirInstructionKind::ConstantI32(_)
                | MirInstructionKind::ConstantF64(_)
                | MirInstructionKind::BinaryI32 { .. }
                | MirInstructionKind::BinaryF64 { .. }
                | MirInstructionKind::CompareF64 { .. }
                | MirInstructionKind::NegF64 { .. }
                | MirInstructionKind::TruthyF64 { .. }
                | MirInstructionKind::ToInt32F64 { .. }
                | MirInstructionKind::I32ToF64 { .. }
                | MirInstructionKind::U32ToF64 { .. }
                | MirInstructionKind::RefineValue { .. }
                | MirInstructionKind::RefineCallTarget { .. }
                | MirInstructionKind::CheckBounds { .. }
                | MirInstructionKind::MergeValue { .. }
                | MirInstructionKind::MaterializeEnvironment { .. }
                | MirInstructionKind::Allocate { .. } => {}
            }
        }

        match block.terminator.kind {
            MirTerminatorKind::Return { value: Some(value) } => {
                record_value_reason(
                    &mut analysis,
                    &mut worklist,
                    &aliases,
                    value,
                    EscapeReason::Returned,
                );
            }
            MirTerminatorKind::Throw { value } => {
                record_value_reason(
                    &mut analysis,
                    &mut worklist,
                    &aliases,
                    value,
                    EscapeReason::Thrown,
                );
            }
            MirTerminatorKind::Jump { .. }
            | MirTerminatorKind::Branch { .. }
            | MirTerminatorKind::Return { value: None } => {}
        }
    }

    for base in loaded_bases {
        let retained = analysis
            .candidates
            .get(&base)
            .map(|candidate| candidate.retains.iter().copied().collect::<Vec<_>>())
            .unwrap_or_default();
        for value in retained {
            record_reason(
                &mut analysis,
                &mut worklist,
                value,
                EscapeReason::LoadedFromAggregate(base),
            );
        }
    }

    while let Some(value) = worklist.pop() {
        let retained = analysis
            .candidates
            .get(&value)
            .map(|candidate| candidate.retains.iter().copied().collect::<Vec<_>>())
            .unwrap_or_default();
        for retained_value in retained {
            if !analysis
                .candidates
                .get(&retained_value)
                .map(|candidate| candidate.escapes)
                .unwrap_or(false)
            {
                record_reason(
                    &mut analysis,
                    &mut worklist,
                    retained_value,
                    EscapeReason::ReachableFrom(value),
                );
            }
        }
    }

    analysis.summary.candidates = analysis.candidates.len();
    analysis.summary.escaping = analysis
        .candidates
        .values()
        .filter(|candidate| candidate.escapes)
        .count();
    analysis.summary.non_escaping = analysis.summary.candidates - analysis.summary.escaping;
    Ok(analysis)
}

fn collect_escape_candidates(function: &MirFunction) -> BTreeMap<ValueId, MirEscapeCandidate> {
    let mut candidates = BTreeMap::new();
    for block in &function.blocks {
        for instruction in &block.instructions {
            let Some(result) = instruction.result else {
                continue;
            };
            let Some(kind) = candidate_kind(&instruction.kind) else {
                continue;
            };
            candidates.insert(
                result,
                MirEscapeCandidate {
                    kind,
                    escapes: false,
                    reasons: BTreeSet::new(),
                    retains: BTreeSet::new(),
                },
            );
        }
    }
    candidates
}

fn candidate_kind(kind: &MirInstructionKind) -> Option<EscapeCandidateKind> {
    match kind {
        MirInstructionKind::MaterializeEnvironment { .. } => {
            Some(EscapeCandidateKind::MaterializedEnvironment)
        }
        MirInstructionKind::Allocate { family, .. } => {
            Some(EscapeCandidateKind::Allocation(*family))
        }
        MirInstructionKind::CreateClosure { .. } => Some(EscapeCandidateKind::Closure),
        MirInstructionKind::CreateAsyncActivation { .. } => {
            Some(EscapeCandidateKind::AsyncActivation)
        }
        MirInstructionKind::CreateGeneratorObject { .. } => {
            Some(EscapeCandidateKind::GeneratorObject)
        }
        MirInstructionKind::LoadArgument { .. }
        | MirInstructionKind::ConstantI32(_)
        | MirInstructionKind::ConstantF64(_)
        | MirInstructionKind::BinaryI32 { .. }
        | MirInstructionKind::BinaryF64 { .. }
        | MirInstructionKind::CompareF64 { .. }
        | MirInstructionKind::NegF64 { .. }
        | MirInstructionKind::TruthyF64 { .. }
        | MirInstructionKind::ToInt32F64 { .. }
        | MirInstructionKind::I32ToF64 { .. }
        | MirInstructionKind::U32ToF64 { .. }
        | MirInstructionKind::RefineValue { .. }
        | MirInstructionKind::RefineCallTarget { .. }
        | MirInstructionKind::CheckBounds { .. }
        | MirInstructionKind::MergeValue { .. }
        | MirInstructionKind::LoadLocation { .. }
        | MirInstructionKind::StoreLocation { .. }
        | MirInstructionKind::Await { .. }
        | MirInstructionKind::Yield { .. }
        | MirInstructionKind::Call { .. } => None,
    }
}

pub(crate) fn collect_candidate_aliases(
    function: &MirFunction,
) -> BTreeMap<ValueId, CandidateAliasSet> {
    let mut aliases = BTreeMap::new();
    let mut merge_instructions = Vec::new();

    for block in &function.blocks {
        for instruction in &block.instructions {
            let Some(result) = instruction.result else {
                continue;
            };
            match &instruction.kind {
                MirInstructionKind::MergeValue { inputs } => {
                    aliases.entry(result).or_default();
                    merge_instructions.push((result, inputs.clone()));
                }
                MirInstructionKind::RefineValue { value, .. } => {
                    let mut alias: CandidateAliasSet =
                        aliases.get(value).cloned().unwrap_or_default();
                    if alias.candidates.is_empty() && !alias.may_alias_external_heap {
                        alias.candidates.insert(*value);
                    }
                    aliases.insert(result, alias);
                }
                MirInstructionKind::RefineCallTarget { value, .. } => {
                    let mut alias: CandidateAliasSet =
                        aliases.get(value).cloned().unwrap_or_default();
                    if alias.candidates.is_empty() && !alias.may_alias_external_heap {
                        alias.candidates.insert(*value);
                    }
                    aliases.insert(result, alias);
                }
                MirInstructionKind::CheckBounds { index, .. } => {
                    let mut alias: CandidateAliasSet =
                        aliases.get(index).cloned().unwrap_or_default();
                    if alias.candidates.is_empty() && !alias.may_alias_external_heap {
                        alias.candidates.insert(*index);
                    }
                    aliases.insert(result, alias);
                }
                MirInstructionKind::LoadArgument { .. }
                | MirInstructionKind::LoadLocation { .. }
                | MirInstructionKind::Call { .. } => {
                    aliases.insert(result, CandidateAliasSet::external_heap());
                }
                MirInstructionKind::MaterializeEnvironment { .. }
                | MirInstructionKind::Allocate { .. }
                | MirInstructionKind::CreateClosure { .. }
                | MirInstructionKind::CreateAsyncActivation { .. }
                | MirInstructionKind::CreateGeneratorObject { .. } => {
                    aliases.insert(result, CandidateAliasSet::candidate(result));
                }
                MirInstructionKind::ConstantI32(_)
                | MirInstructionKind::ConstantF64(_)
                | MirInstructionKind::BinaryI32 { .. }
                | MirInstructionKind::BinaryF64 { .. }
                | MirInstructionKind::CompareF64 { .. }
                | MirInstructionKind::NegF64 { .. }
                | MirInstructionKind::TruthyF64 { .. }
                | MirInstructionKind::ToInt32F64 { .. }
                | MirInstructionKind::I32ToF64 { .. }
                | MirInstructionKind::U32ToF64 { .. } => {
                    aliases.entry(result).or_default();
                }
                MirInstructionKind::StoreLocation { .. }
                | MirInstructionKind::Await { .. }
                | MirInstructionKind::Yield { .. } => {}
            }
        }
    }

    let mut changed = true;
    while changed {
        changed = false;
        for (result, inputs) in &merge_instructions {
            let mut merged = CandidateAliasSet::default();
            for (_, input) in inputs {
                let alias = aliases.get(input).cloned().unwrap_or_default();
                merged.union_in_place(&alias);
            }
            let entry = aliases.entry(*result).or_default();
            if *entry != merged {
                *entry = merged;
                changed = true;
            }
        }
    }

    aliases
}

fn add_alias_edge(
    analysis: &mut MirEscapeAnalysis,
    aliases: &BTreeMap<ValueId, CandidateAliasSet>,
    owner: ValueId,
    operand: Option<ValueId>,
) {
    let Some(operand) = operand else {
        return;
    };
    let alias = aliases.get(&operand).cloned().unwrap_or_default();
    add_retained_candidates(analysis, owner, &alias.candidates);
}

fn add_retained_candidates(
    analysis: &mut MirEscapeAnalysis,
    owner: ValueId,
    retained: &BTreeSet<ValueId>,
) {
    let Some(candidate) = analysis.candidates.get_mut(&owner) else {
        return;
    };
    for retained_value in retained {
        if *retained_value != owner {
            candidate.retains.insert(*retained_value);
        }
    }
}

fn record_value_reason(
    analysis: &mut MirEscapeAnalysis,
    worklist: &mut Vec<ValueId>,
    aliases: &BTreeMap<ValueId, CandidateAliasSet>,
    value: ValueId,
    reason: EscapeReason,
) {
    let alias = aliases.get(&value).cloned().unwrap_or_default();
    record_alias_reason(analysis, worklist, &alias, reason);
}

fn record_alias_reason(
    analysis: &mut MirEscapeAnalysis,
    worklist: &mut Vec<ValueId>,
    alias: &CandidateAliasSet,
    reason: EscapeReason,
) {
    for candidate in &alias.candidates {
        record_reason(analysis, worklist, *candidate, reason);
    }
}

fn record_reason(
    analysis: &mut MirEscapeAnalysis,
    worklist: &mut Vec<ValueId>,
    value: ValueId,
    reason: EscapeReason,
) {
    let Some(candidate) = analysis.candidates.get_mut(&value) else {
        return;
    };
    if candidate.reasons.insert(reason) && !candidate.escapes {
        candidate.escapes = true;
        worklist.push(value);
    }
}
