use std::collections::{BTreeMap, BTreeSet};

use super::ir::{
    AllocationBehavior, AllocationFamily, AllocationSiteId, BlockId, CallAbi, CallTarget,
    CallableMetadataId, DebugSite, EffectBundle, FieldId, HeapEdgeKind, I32BinaryOp,
    MemoryLocation, MirBlock, MirFunction, MirInstruction, MirInstructionKind, MirTerminator,
    MirTerminatorKind, RuntimeHelperId, SafepointBehavior, ValueId, WriteBarrierPlan,
};
use super::verifier::{IrStage, IrVerificationError, verify_mir_function};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AsyncResumeKind {
    Initial,
    Normal,
    Throw,
}

impl AsyncResumeKind {
    pub const fn code(self) -> i32 {
        match self {
            Self::Initial => 0,
            Self::Normal => 1,
            Self::Throw => 2,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AsyncActivationCapture {
    pub argument_index: usize,
    pub location: MemoryLocation,
    pub edge_kind: HeapEdgeKind,
    pub barrier: WriteBarrierPlan,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AsyncSplitValueSource {
    Argument(usize),
    Undefined,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AsyncSplitConfig {
    pub outer_name: String,
    pub inner_name: String,
    pub inner_function_id: u32,
    pub promise_site: AllocationSiteId,
    pub activation_site: AllocationSiteId,
    pub metadata: CallableMetadataId,
    pub realm_source: AsyncSplitValueSource,
    pub receiver_source: AsyncSplitValueSource,
    pub initial_resume_point: u32,
    pub captured_arguments: Vec<AsyncActivationCapture>,
    pub register_activation_helper: Option<RuntimeHelperId>,
    pub process_post_call_helper: Option<RuntimeHelperId>,
    pub settle_fulfill_helper: RuntimeHelperId,
    pub settle_reject_helper: RuntimeHelperId,
    pub invalid_resume_helper: RuntimeHelperId,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SplitAsyncMir {
    pub outer: MirFunction,
    pub inner: MirFunction,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct AwaitSite {
    block: BlockId,
    activation: ValueId,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct ResumeRegionPlan {
    await_block: BlockId,
    continuation_target: BlockId,
    dispatch_target: BlockId,
    region: BTreeSet<BlockId>,
    original_rewrite_blocks: BTreeSet<BlockId>,
    cloned_blocks: BTreeSet<BlockId>,
    clone_root_targets: BTreeMap<BlockId, BlockId>,
    clone_plans: Vec<RegionClonePlan>,
    activation_value: ValueId,
    spills: BTreeMap<ValueId, MemoryLocation>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct RegionClonePlan {
    root: BlockId,
    region: BTreeSet<BlockId>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct MergePredecessorAlias {
    original_predecessor: BlockId,
    cloned_predecessor: BlockId,
    value_map: BTreeMap<ValueId, ValueId>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum BlockReloadSource {
    ActivationArgument,
    Spill(MemoryLocation),
}

#[derive(Default)]
struct BlockRewritePlan {
    prefix_instructions: Vec<MirInstruction>,
    rewritten_values: BTreeMap<ValueId, ValueId>,
}

pub fn split_async_resume_function(
    body: &MirFunction,
    config: &AsyncSplitConfig,
) -> Result<SplitAsyncMir, IrVerificationError> {
    verify_mir_function(body)?;

    let mut builder = AsyncSplitBuilder::new(body, config);
    builder.collect_resume_targets()?;
    builder.validate_resume_regions()?;

    let inner = builder.build_inner()?;
    verify_mir_function(&inner)?;

    let outer = builder.build_outer()?;
    verify_mir_function(&outer)?;

    Ok(SplitAsyncMir { outer, inner })
}

struct AsyncSplitBuilder<'a> {
    body: &'a MirFunction,
    config: &'a AsyncSplitConfig,
    next_block_id: u32,
    next_value_id: u32,
    next_spill_field: u32,
    resume_targets: BTreeMap<u32, BlockId>,
    resume_sites: BTreeMap<u32, AwaitSite>,
    resume_regions: BTreeMap<u32, ResumeRegionPlan>,
    throw_resume_targets: BTreeMap<u32, BlockId>,
    merge_predecessor_aliases: BTreeMap<BlockId, Vec<MergePredecessorAlias>>,
}

impl<'a> AsyncSplitBuilder<'a> {
    fn new(body: &'a MirFunction, config: &'a AsyncSplitConfig) -> Self {
        Self {
            body,
            config,
            next_block_id: next_block_id(body),
            next_value_id: next_value_id(body),
            next_spill_field: next_spill_field(config),
            resume_targets: BTreeMap::new(),
            resume_sites: BTreeMap::new(),
            resume_regions: BTreeMap::new(),
            throw_resume_targets: BTreeMap::new(),
            merge_predecessor_aliases: BTreeMap::new(),
        }
    }

    fn collect_resume_targets(&mut self) -> Result<(), IrVerificationError> {
        for block in &self.body.blocks {
            let await_index = block.instructions.iter().position(|instruction| {
                matches!(instruction.kind, MirInstructionKind::Await { .. })
            });
            let Some(await_index) = await_index else {
                continue;
            };

            if await_index + 1 != block.instructions.len() {
                return Err(self.error(format!(
                    "block {} await must be the final instruction before async splitting",
                    block.id.raw()
                )));
            }

            let MirInstructionKind::Await {
                activation,
                resume_point,
                ..
            } = block.instructions[await_index].kind
            else {
                unreachable!("matched await instruction");
            };

            let continuation_target = match block.terminator.kind {
                MirTerminatorKind::Jump {
                    target,
                    is_loop_backedge: false,
                } => target,
                _ => {
                    return Err(self.error(format!(
                        "block {} await must end in a non-loop jump to its continuation block",
                        block.id.raw()
                    )));
                }
            };

            if self
                .resume_targets
                .insert(resume_point, continuation_target)
                .is_some()
            {
                return Err(self.error(format!("duplicate async resume point {}", resume_point)));
            }
            self.resume_sites.insert(
                resume_point,
                AwaitSite {
                    block: block.id,
                    activation,
                },
            );
        }

        Ok(())
    }

    fn validate_resume_regions(&mut self) -> Result<(), IrVerificationError> {
        let blocks = block_map(self.body);
        let predecessors = collect_predecessors(self.body);
        let resume_points: Vec<u32> = self.resume_targets.keys().copied().collect();
        for resume_point in resume_points {
            let continuation_target = self.resume_targets[&resume_point];
            let await_site = self.resume_sites[&resume_point];
            let region = reachable_region(continuation_target, &blocks);
            let region_defs = collect_region_definitions(&region, &blocks);
            let free_values = collect_region_free_values(&region, &region_defs, &blocks);
            let mut spills = BTreeMap::new();
            for value in free_values {
                if value == await_site.activation {
                    continue;
                }
                spills.insert(value, self.fresh_spill_location());
            }
            self.resume_regions.insert(
                resume_point,
                ResumeRegionPlan {
                    await_block: await_site.block,
                    continuation_target,
                    dispatch_target: continuation_target,
                    region,
                    original_rewrite_blocks: BTreeSet::new(),
                    cloned_blocks: BTreeSet::new(),
                    clone_root_targets: BTreeMap::new(),
                    clone_plans: Vec::new(),
                    activation_value: await_site.activation,
                    spills,
                },
            );
        }
        self.plan_resume_region_clones(&blocks, &predecessors)?;
        Ok(())
    }

    fn build_inner(&mut self) -> Result<MirFunction, IrVerificationError> {
        self.allocate_throw_resume_blocks();
        let cloned_blocks = self.materialize_region_clones()?;

        let initial_entry = self.body.entry;
        let dispatcher_entry = self.fresh_block();
        let kind_dispatch = self.fresh_block();
        let normal_dispatch = self.fresh_block();
        let throw_kind_dispatch = self.fresh_block();
        let throw_dispatch = self.fresh_block();
        let invalid_resume = self.fresh_block();

        let dispatch_values = DispatchValues::allocate(self);
        let mut blocks = vec![
            self.build_dispatch_entry(
                dispatcher_entry,
                kind_dispatch,
                initial_entry,
                &dispatch_values,
            ),
            self.build_kind_dispatch(
                kind_dispatch,
                normal_dispatch,
                throw_kind_dispatch,
                &dispatch_values,
            ),
            self.build_throw_kind_dispatch(
                throw_kind_dispatch,
                throw_dispatch,
                invalid_resume,
                &dispatch_values,
            ),
        ];

        blocks.extend(self.build_resume_point_dispatch(
            ResumeDispatchFlavor::Normal,
            normal_dispatch,
            invalid_resume,
            dispatch_values.resume_point,
        )?);
        blocks.extend(self.build_resume_point_dispatch(
            ResumeDispatchFlavor::Throw,
            throw_dispatch,
            invalid_resume,
            dispatch_values.resume_point,
        )?);
        blocks.push(self.build_invalid_resume_block(invalid_resume));

        for block in &self.body.blocks {
            blocks.push(self.rewrite_body_block(block)?);
        }
        blocks.extend(cloned_blocks);
        blocks.extend(self.build_throw_resume_blocks());

        Ok(MirFunction {
            name: self.config.inner_name.clone(),
            entry: dispatcher_entry,
            environment: self.body.environment.clone(),
            blocks,
        })
    }

    fn build_outer(&mut self) -> Result<MirFunction, IrVerificationError> {
        let mut instructions = Vec::new();
        let environment = self.body.environment.clone();
        let mut activation_environment = None;

        if environment.requires_materialized_environment() {
            let shape_id = environment.lexical_shape_id.ok_or_else(|| {
                self.error(
                    "outer async wrapper needs a lexical shape id to capture the current environment"
                        .to_string(),
                )
            })?;
            let environment_value = self.fresh_value();
            instructions.push(MirInstruction::new(
                Some(environment_value),
                MirInstructionKind::MaterializeEnvironment { shape_id },
                EffectBundle::default(),
            ));
            activation_environment = Some(environment_value);
        }

        let realm = self.lower_value_source(&mut instructions, self.config.realm_source)?;

        let receiver = self.lower_value_source(&mut instructions, self.config.receiver_source)?;

        let mut captured_arguments = Vec::with_capacity(self.config.captured_arguments.len());
        for capture in &self.config.captured_arguments {
            let value = self.fresh_value();
            instructions.push(MirInstruction::new(
                Some(value),
                MirInstructionKind::LoadArgument {
                    index: capture.argument_index,
                },
                EffectBundle::default(),
            ));
            captured_arguments.push((capture.clone(), value));
        }

        let promise = self.fresh_value();
        instructions.push(MirInstruction::new(
            Some(promise),
            MirInstructionKind::Allocate {
                site: self.config.promise_site,
                family: AllocationFamily::Promise,
            },
            EffectBundle::default()
                .with_allocation(AllocationBehavior::Nursery)
                .with_safepoint(SafepointBehavior::AllocationSlowPath),
        ));

        let activation = self.fresh_value();
        instructions.push(MirInstruction::new(
            Some(activation),
            MirInstructionKind::CreateAsyncActivation {
                site: self.config.activation_site,
                metadata: self.config.metadata,
                environment: activation_environment,
                result_promise: promise,
                realm,
                receiver,
                initial_resume_point: self.config.initial_resume_point,
            },
            EffectBundle::default()
                .with_allocation(AllocationBehavior::Nursery)
                .with_safepoint(SafepointBehavior::AllocationSlowPath),
        ));

        for (capture, value) in captured_arguments {
            instructions.push(MirInstruction::new(
                None,
                MirInstructionKind::StoreLocation {
                    base: activation,
                    location: capture.location,
                    value,
                    edge_kind: capture.edge_kind,
                },
                EffectBundle::default().with_barrier(capture.barrier),
            ));
        }

        if let Some(helper_id) = self.config.register_activation_helper {
            let inner_function_id = self.fresh_value();
            let inner_function_id_value = i32::try_from(self.config.inner_function_id).map_err(
                |_| self.error("async inner function id must fit in i32".to_string()),
            )?;
            instructions.push(MirInstruction::new(
                Some(inner_function_id),
                MirInstructionKind::ConstantI32(inner_function_id_value),
                EffectBundle::default(),
            ));
            instructions.push(MirInstruction::new(
                None,
                MirInstructionKind::Call {
                    target: CallTarget::RuntimeHelper(helper_id),
                    abi: CallAbi::RuntimeSafepoint,
                    args: vec![activation, inner_function_id],
                    host_wait: None,
                },
                EffectBundle::default().with_safepoint(SafepointBehavior::Call),
            ));
        }

        let initial_kind = self.fresh_value();
        instructions.push(MirInstruction::new(
            Some(initial_kind),
            MirInstructionKind::ConstantI32(AsyncResumeKind::Initial.code()),
            EffectBundle::default(),
        ));

        let initial_resume_point = self.fresh_value();
        let initial_resume_point_value = i32::try_from(self.config.initial_resume_point)
            .map_err(|_| self.error("initial async resume point must fit in i32".to_string()))?;
        instructions.push(MirInstruction::new(
            Some(initial_resume_point),
            MirInstructionKind::ConstantI32(initial_resume_point_value),
            EffectBundle::default(),
        ));

        let initial_resume_value = self.fresh_value();
        instructions.push(MirInstruction::new(
            Some(initial_resume_value),
            MirInstructionKind::ConstantI32(0),
            EffectBundle::default(),
        ));

        instructions.push(MirInstruction::new(
            None,
            MirInstructionKind::Call {
                target: CallTarget::ManagedFunction(self.config.inner_function_id),
                abi: CallAbi::Managed,
                args: vec![
                    activation,
                    initial_kind,
                    initial_resume_point,
                    initial_resume_value,
                ],
                host_wait: None,
            },
            EffectBundle::default().with_safepoint(SafepointBehavior::Call),
        ));

        if let Some(helper_id) = self.config.process_post_call_helper {
            instructions.push(MirInstruction::new(
                None,
                MirInstructionKind::Call {
                    target: CallTarget::RuntimeHelper(helper_id),
                    abi: CallAbi::RuntimeSafepoint,
                    args: vec![activation],
                    host_wait: None,
                },
                EffectBundle::default().with_safepoint(SafepointBehavior::Call),
            ));
        }

        Ok(MirFunction {
            name: self.config.outer_name.clone(),
            entry: BlockId::new(0),
            environment,
            blocks: vec![MirBlock::new(
                BlockId::new(0),
                instructions,
                MirTerminator::new(
                    MirTerminatorKind::Return {
                        value: Some(promise),
                    },
                    EffectBundle::default(),
                ),
            )],
        })
    }

    fn lower_value_source(
        &mut self,
        instructions: &mut Vec<MirInstruction>,
        source: AsyncSplitValueSource,
    ) -> Result<ValueId, IrVerificationError> {
        let value = self.fresh_value();
        instructions.push(match source {
            AsyncSplitValueSource::Argument(index) => MirInstruction::new(
                Some(value),
                MirInstructionKind::LoadArgument { index },
                EffectBundle::default(),
            ),
            AsyncSplitValueSource::Undefined => MirInstruction::new(
                Some(value),
                MirInstructionKind::ConstantI32(0),
                EffectBundle::default(),
            ),
        });
        Ok(value)
    }

    fn plan_resume_region_clones(
        &mut self,
        blocks: &BTreeMap<BlockId, &MirBlock>,
        predecessors: &BTreeMap<BlockId, BTreeSet<BlockId>>,
    ) -> Result<(), IrVerificationError> {
        let mut clone_roots = self
            .resume_regions
            .keys()
            .copied()
            .map(|resume_point| (resume_point, BTreeSet::new()))
            .collect::<BTreeMap<_, _>>();

        for (&resume_point, plan) in &self.resume_regions {
            for &block_id in &plan.region {
                if !external_region_predecessors(block_id, plan, &plan.region, predecessors)
                    .is_empty()
                {
                    clone_roots
                        .get_mut(&resume_point)
                        .expect("resume point clone root set should exist")
                        .insert(block_id);
                }
            }
        }

        let plans = self
            .resume_regions
            .iter()
            .map(|(&resume_point, plan)| (resume_point, plan.clone()))
            .collect::<Vec<_>>();
        for index in 0..plans.len() {
            let (lhs_point, lhs) = &plans[index];
            for (rhs_point, rhs) in plans.iter().skip(index + 1) {
                if lhs.region.is_disjoint(&rhs.region) {
                    continue;
                }
                if lhs.region.is_subset(&rhs.region) || rhs.region.is_subset(&lhs.region) {
                    continue;
                }
                let overlap = lhs
                    .region
                    .intersection(&rhs.region)
                    .copied()
                    .collect::<BTreeSet<_>>();
                add_overlap_clone_roots(
                    clone_roots
                        .get_mut(lhs_point)
                        .expect("lhs clone root set should exist"),
                    lhs,
                    &overlap,
                    predecessors,
                );
                add_overlap_clone_roots(
                    clone_roots
                        .get_mut(rhs_point)
                        .expect("rhs clone root set should exist"),
                    rhs,
                    &overlap,
                    predecessors,
                );
            }
        }

        let await_blocks = self
            .resume_sites
            .values()
            .map(|site| site.block)
            .collect::<BTreeSet<_>>();
        let resume_points = self.resume_regions.keys().copied().collect::<Vec<_>>();
        for resume_point in resume_points {
            let plan = self
                .resume_regions
                .get_mut(&resume_point)
                .expect("resume region should exist");
            let roots = minimize_clone_roots(
                clone_roots.remove(&resume_point).unwrap_or_default(),
                &plan.region,
                blocks,
            );

            let mut cloned_original_blocks = BTreeSet::new();
            let mut clone_plans = Vec::new();
            for root in roots {
                let clone_region = reachable_clone_region_with_frontiers(
                    root,
                    &plan.region,
                    blocks,
                    &await_blocks,
                );
                if clone_region.is_empty() {
                    continue;
                }
                cloned_original_blocks.extend(clone_region.iter().copied());
                clone_plans.push(RegionClonePlan {
                    root,
                    region: clone_region,
                });
            }

            plan.original_rewrite_blocks = plan
                .region
                .difference(&cloned_original_blocks)
                .copied()
                .collect();
            plan.clone_plans = clone_plans;
        }

        Ok(())
    }

    fn materialize_region_clones(&mut self) -> Result<Vec<MirBlock>, IrVerificationError> {
        let resume_points = self.resume_regions.keys().copied().collect::<Vec<_>>();
        let mut emitted = Vec::new();

        for resume_point in resume_points {
            let clone_plans = self.resume_regions[&resume_point].clone_plans.clone();
            if clone_plans.is_empty() {
                continue;
            }

            let mut prepared = Vec::with_capacity(clone_plans.len());
            for clone_plan in &clone_plans {
                let mut block_map = BTreeMap::new();
                let mut value_map = BTreeMap::new();
                for original_block in &self.body.blocks {
                    if !clone_plan.region.contains(&original_block.id) {
                        continue;
                    }
                    block_map.insert(original_block.id, self.fresh_block());
                    for instruction in &original_block.instructions {
                        if let Some(result) = instruction.result {
                            value_map.insert(result, self.fresh_value());
                        }
                    }
                }
                let preheader =
                    if clone_plan.root == self.resume_regions[&resume_point].continuation_target {
                        Some(self.fresh_block())
                    } else {
                        None
                    };
                prepared.push((clone_plan.clone(), block_map, value_map, preheader));
            }

            {
                let plan = self
                    .resume_regions
                    .get_mut(&resume_point)
                    .expect("resume region should exist");
                for (clone_plan, block_map, _value_map, preheader) in &prepared {
                    let cloned_root = block_map[&clone_plan.root];
                    plan.clone_root_targets.insert(clone_plan.root, cloned_root);
                    plan.cloned_blocks.extend(block_map.values().copied());
                    if clone_plan.root == plan.continuation_target {
                        plan.dispatch_target = preheader.unwrap_or(cloned_root);
                    }
                }
            }

            for (clone_plan, block_map, value_map, preheader) in prepared {
                self.record_merge_predecessor_aliases(&clone_plan, &block_map, &value_map);
                if let Some(preheader_block) = preheader {
                    emitted.push(MirBlock::new(
                        preheader_block,
                        Vec::new(),
                        MirTerminator::new(
                            MirTerminatorKind::Jump {
                                target: block_map[&clone_plan.root],
                                is_loop_backedge: false,
                            },
                            EffectBundle::default(),
                        ),
                    ));
                }

                for original_block in &self.body.blocks {
                    if !clone_plan.region.contains(&original_block.id) {
                        continue;
                    }
                    let cloned = clone_block_for_async_region(
                        original_block,
                        &block_map,
                        &value_map,
                        preheader.filter(|_| original_block.id == clone_plan.root),
                        self.resume_regions[&resume_point].await_block,
                        &self.resume_regions[&resume_point].clone_root_targets,
                    );
                    emitted.push(self.rewrite_body_block(&cloned)?);
                }
            }
        }

        Ok(emitted)
    }

    fn record_merge_predecessor_aliases(
        &mut self,
        clone_plan: &RegionClonePlan,
        block_map: &BTreeMap<BlockId, BlockId>,
        value_map: &BTreeMap<ValueId, ValueId>,
    ) {
        for original_block in &self.body.blocks {
            if !clone_plan.region.contains(&original_block.id) {
                continue;
            }
            let cloned_predecessor = block_map[&original_block.id];
            match original_block.terminator.kind {
                MirTerminatorKind::Jump { target, .. } => {
                    self.record_merge_predecessor_alias(
                        clone_plan,
                        original_block.id,
                        cloned_predecessor,
                        target,
                        value_map,
                    );
                }
                MirTerminatorKind::Branch {
                    then_target,
                    else_target,
                    ..
                } => {
                    self.record_merge_predecessor_alias(
                        clone_plan,
                        original_block.id,
                        cloned_predecessor,
                        then_target,
                        value_map,
                    );
                    self.record_merge_predecessor_alias(
                        clone_plan,
                        original_block.id,
                        cloned_predecessor,
                        else_target,
                        value_map,
                    );
                }
                MirTerminatorKind::Return { .. } | MirTerminatorKind::Throw { .. } => {}
            }
        }
    }

    fn record_merge_predecessor_alias(
        &mut self,
        clone_plan: &RegionClonePlan,
        original_predecessor: BlockId,
        cloned_predecessor: BlockId,
        target: BlockId,
        value_map: &BTreeMap<ValueId, ValueId>,
    ) {
        if clone_plan.region.contains(&target) {
            return;
        }
        self.merge_predecessor_aliases
            .entry(target)
            .or_default()
            .push(MergePredecessorAlias {
                original_predecessor,
                cloned_predecessor,
                value_map: value_map.clone(),
            });
    }

    fn rewrite_block_terminator(
        &self,
        block_id: BlockId,
        terminator: &MirTerminator,
        rewrites: &BTreeMap<ValueId, ValueId>,
    ) -> MirTerminator {
        let mut rewritten = rewrite_terminator_operands(terminator, rewrites);
        match &mut rewritten.kind {
            MirTerminatorKind::Jump { target, .. } => {
                *target = self
                    .redirect_block_edge(block_id, *target)
                    .unwrap_or(*target);
            }
            MirTerminatorKind::Branch {
                then_target,
                else_target,
                ..
            } => {
                *then_target = self
                    .redirect_block_edge(block_id, *then_target)
                    .unwrap_or(*then_target);
                *else_target = self
                    .redirect_block_edge(block_id, *else_target)
                    .unwrap_or(*else_target);
            }
            MirTerminatorKind::Return { .. } | MirTerminatorKind::Throw { .. } => {}
        }
        rewritten
    }

    fn redirect_block_edge(&self, block_id: BlockId, target: BlockId) -> Option<BlockId> {
        let mut plans = self
            .resume_regions
            .values()
            .filter(|plan| {
                plan.original_rewrite_blocks.contains(&block_id)
                    || plan.cloned_blocks.contains(&block_id)
            })
            .collect::<Vec<_>>();
        plans.sort_by_key(|plan| plan.region.len());
        for plan in plans {
            if let Some(cloned_target) = plan.clone_root_targets.get(&target).copied() {
                return Some(cloned_target);
            }
        }
        None
    }

    fn rewrite_body_block(&mut self, block: &MirBlock) -> Result<MirBlock, IrVerificationError> {
        let await_region = self
            .resume_regions
            .values()
            .find(|plan| plan.await_block == block.id)
            .cloned();
        let spill_source_values = await_region
            .as_ref()
            .map(|plan| plan.spills.keys().copied().collect::<Vec<_>>())
            .unwrap_or_default();
        let rewrite_plan = self.build_block_rewrite_plan(block, spill_source_values);

        let mut instructions = rewrite_plan.prefix_instructions;
        for instruction in &block.instructions {
            if matches!(instruction.kind, MirInstructionKind::Await { .. }) {
                if let Some(plan) = await_region.as_ref() {
                    let activation = resolve_rewritten_value(
                        plan.activation_value,
                        &rewrite_plan.rewritten_values,
                    );
                    for (value, location) in &plan.spills {
                        let source =
                            resolve_rewritten_value(*value, &rewrite_plan.rewritten_values);
                        instructions.push(attach_debug_site(
                            MirInstruction::new(
                                None,
                                MirInstructionKind::StoreLocation {
                                    base: activation,
                                    location: *location,
                                    value: source,
                                    edge_kind: HeapEdgeKind::TaggedValue,
                                },
                                EffectBundle::default().with_barrier(WriteBarrierPlan::PreAndPost),
                            ),
                            instruction.debug_site.clone(),
                        ));
                    }
                }
            }
            let mut rewritten =
                rewrite_instruction_operands(instruction, &rewrite_plan.rewritten_values);
            self.extend_merge_inputs_for_cloned_predecessors(
                block.id,
                instruction,
                &mut rewritten,
                &rewrite_plan.rewritten_values,
            );
            instructions.push(rewritten);
        }

        let mut terminator = self.rewrite_block_terminator(
            block.id,
            &block.terminator,
            &rewrite_plan.rewritten_values,
        );
        if await_region.is_some() {
            terminator = MirTerminator::new(
                MirTerminatorKind::Return { value: None },
                EffectBundle::default(),
            );
        }

        if await_region.is_none() {
            match terminator.kind.clone() {
                MirTerminatorKind::Return { value } => {
                    let activation = self.ensure_argument_value(&mut instructions, 0);
                    let completion = match value {
                        Some(value) => value,
                        None => {
                            let undefined = self.fresh_value();
                            instructions.push(MirInstruction::new(
                                Some(undefined),
                                MirInstructionKind::ConstantI32(0),
                                EffectBundle::default(),
                            ));
                            undefined
                        }
                    };
                    instructions.push(attach_debug_site(
                        MirInstruction::new(
                            None,
                            MirInstructionKind::Call {
                                target: CallTarget::RuntimeHelper(
                                    self.config.settle_fulfill_helper,
                                ),
                                abi: CallAbi::RuntimeSafepoint,
                                args: vec![activation, completion],
                                host_wait: None,
                            },
                            EffectBundle::default().with_safepoint(SafepointBehavior::Call),
                        ),
                        block.terminator.debug_site.clone(),
                    ));
                    terminator = MirTerminator::new(
                        MirTerminatorKind::Return { value: None },
                        EffectBundle::default(),
                    );
                }
                MirTerminatorKind::Throw { value } => {
                    let activation = self.ensure_argument_value(&mut instructions, 0);
                    instructions.push(attach_debug_site(
                        MirInstruction::new(
                            None,
                            MirInstructionKind::Call {
                                target: CallTarget::RuntimeHelper(self.config.settle_reject_helper),
                                abi: CallAbi::RuntimeSafepoint,
                                args: vec![activation, value],
                                host_wait: None,
                            },
                            EffectBundle::default().with_safepoint(SafepointBehavior::Call),
                        ),
                        block.terminator.debug_site.clone(),
                    ));
                    terminator = MirTerminator::new(
                        MirTerminatorKind::Return { value: None },
                        EffectBundle::default(),
                    );
                }
                _ => {}
            }
        }

        Ok(MirBlock::new(block.id, instructions, terminator))
    }

    fn extend_merge_inputs_for_cloned_predecessors(
        &self,
        block_id: BlockId,
        original_instruction: &MirInstruction,
        rewritten_instruction: &mut MirInstruction,
        rewrites: &BTreeMap<ValueId, ValueId>,
    ) {
        let MirInstructionKind::MergeValue {
            inputs: original_inputs,
        } = &original_instruction.kind
        else {
            return;
        };
        let MirInstructionKind::MergeValue { inputs } = &mut rewritten_instruction.kind else {
            return;
        };
        let Some(aliases) = self.merge_predecessor_aliases.get(&block_id) else {
            return;
        };

        for alias in aliases {
            if inputs
                .iter()
                .any(|(predecessor, _)| *predecessor == alias.cloned_predecessor)
            {
                continue;
            }
            let Some((_, original_value)) = original_inputs
                .iter()
                .find(|(predecessor, _)| *predecessor == alias.original_predecessor)
            else {
                continue;
            };
            let mapped_value = alias
                .value_map
                .get(original_value)
                .copied()
                .unwrap_or_else(|| resolve_rewritten_value(*original_value, rewrites));
            inputs.push((alias.cloned_predecessor, mapped_value));
        }
        inputs.sort_by_key(|(predecessor, _)| predecessor.raw());
    }

    fn build_dispatch_entry(
        &mut self,
        block_id: BlockId,
        next_block: BlockId,
        initial_target: BlockId,
        values: &DispatchValues,
    ) -> MirBlock {
        MirBlock::new(
            block_id,
            vec![
                MirInstruction::new(
                    Some(values.resume_kind),
                    MirInstructionKind::LoadArgument { index: 1 },
                    EffectBundle::default(),
                ),
                MirInstruction::new(
                    Some(values.resume_point),
                    MirInstructionKind::LoadArgument { index: 2 },
                    EffectBundle::default(),
                ),
                MirInstruction::new(
                    Some(values.initial_kind),
                    MirInstructionKind::ConstantI32(AsyncResumeKind::Initial.code()),
                    EffectBundle::default(),
                ),
                MirInstruction::new(
                    Some(values.is_initial),
                    MirInstructionKind::BinaryI32 {
                        op: I32BinaryOp::Eq,
                        lhs: values.resume_kind,
                        rhs: values.initial_kind,
                    },
                    EffectBundle::default(),
                ),
            ],
            MirTerminator::new(
                MirTerminatorKind::Branch {
                    condition: values.is_initial,
                    then_target: initial_target,
                    else_target: next_block,
                },
                EffectBundle::default(),
            ),
        )
    }

    fn build_kind_dispatch(
        &mut self,
        block_id: BlockId,
        normal_dispatch: BlockId,
        throw_kind_dispatch: BlockId,
        values: &DispatchValues,
    ) -> MirBlock {
        MirBlock::new(
            block_id,
            vec![
                MirInstruction::new(
                    Some(values.normal_kind),
                    MirInstructionKind::ConstantI32(AsyncResumeKind::Normal.code()),
                    EffectBundle::default(),
                ),
                MirInstruction::new(
                    Some(values.is_normal),
                    MirInstructionKind::BinaryI32 {
                        op: I32BinaryOp::Eq,
                        lhs: values.resume_kind,
                        rhs: values.normal_kind,
                    },
                    EffectBundle::default(),
                ),
            ],
            MirTerminator::new(
                MirTerminatorKind::Branch {
                    condition: values.is_normal,
                    then_target: normal_dispatch,
                    else_target: throw_kind_dispatch,
                },
                EffectBundle::default(),
            ),
        )
    }

    fn build_throw_kind_dispatch(
        &mut self,
        block_id: BlockId,
        throw_dispatch: BlockId,
        invalid_resume: BlockId,
        values: &DispatchValues,
    ) -> MirBlock {
        MirBlock::new(
            block_id,
            vec![
                MirInstruction::new(
                    Some(values.throw_kind),
                    MirInstructionKind::ConstantI32(AsyncResumeKind::Throw.code()),
                    EffectBundle::default(),
                ),
                MirInstruction::new(
                    Some(values.is_throw),
                    MirInstructionKind::BinaryI32 {
                        op: I32BinaryOp::Eq,
                        lhs: values.resume_kind,
                        rhs: values.throw_kind,
                    },
                    EffectBundle::default(),
                ),
            ],
            MirTerminator::new(
                MirTerminatorKind::Branch {
                    condition: values.is_throw,
                    then_target: throw_dispatch,
                    else_target: invalid_resume,
                },
                EffectBundle::default(),
            ),
        )
    }

    fn build_resume_point_dispatch(
        &mut self,
        flavor: ResumeDispatchFlavor,
        start_block: BlockId,
        invalid_resume: BlockId,
        resume_point_value: ValueId,
    ) -> Result<Vec<MirBlock>, IrVerificationError> {
        if self.resume_targets.is_empty() {
            return Ok(vec![MirBlock::new(
                start_block,
                Vec::new(),
                MirTerminator::new(
                    MirTerminatorKind::Jump {
                        target: invalid_resume,
                        is_loop_backedge: false,
                    },
                    EffectBundle::default(),
                ),
            )]);
        }

        let points: Vec<u32> = self.resume_targets.keys().copied().collect();
        let mut block_ids = Vec::with_capacity(points.len());
        block_ids.push(start_block);
        for _ in 1..points.len() {
            block_ids.push(self.fresh_block());
        }

        let mut blocks = Vec::with_capacity(points.len());
        for (index, resume_point) in points.into_iter().enumerate() {
            let block_id = block_ids[index];
            let else_target = block_ids.get(index + 1).copied().unwrap_or(invalid_resume);
            let point_constant = i32::try_from(resume_point).map_err(|_| {
                self.error(format!(
                    "async resume point {} must fit in i32",
                    resume_point
                ))
            })?;
            let constant_value = self.fresh_value();
            let match_value = self.fresh_value();
            let then_target = match flavor {
                ResumeDispatchFlavor::Normal => self.resume_regions[&resume_point].dispatch_target,
                ResumeDispatchFlavor::Throw => self.throw_resume_targets[&resume_point],
            };
            blocks.push(MirBlock::new(
                block_id,
                vec![
                    MirInstruction::new(
                        Some(constant_value),
                        MirInstructionKind::ConstantI32(point_constant),
                        EffectBundle::default(),
                    ),
                    MirInstruction::new(
                        Some(match_value),
                        MirInstructionKind::BinaryI32 {
                            op: I32BinaryOp::Eq,
                            lhs: resume_point_value,
                            rhs: constant_value,
                        },
                        EffectBundle::default(),
                    ),
                ],
                MirTerminator::new(
                    MirTerminatorKind::Branch {
                        condition: match_value,
                        then_target,
                        else_target,
                    },
                    EffectBundle::default(),
                ),
            ));
        }

        Ok(blocks)
    }

    fn build_invalid_resume_block(&mut self, block_id: BlockId) -> MirBlock {
        let activation = self.fresh_value();
        let resume_kind = self.fresh_value();
        let resume_point = self.fresh_value();
        MirBlock::new(
            block_id,
            vec![
                MirInstruction::new(
                    Some(activation),
                    MirInstructionKind::LoadArgument { index: 0 },
                    EffectBundle::default(),
                ),
                MirInstruction::new(
                    Some(resume_kind),
                    MirInstructionKind::LoadArgument { index: 1 },
                    EffectBundle::default(),
                ),
                MirInstruction::new(
                    Some(resume_point),
                    MirInstructionKind::LoadArgument { index: 2 },
                    EffectBundle::default(),
                ),
                MirInstruction::new(
                    None,
                    MirInstructionKind::Call {
                        target: CallTarget::RuntimeHelper(self.config.invalid_resume_helper),
                        abi: CallAbi::RuntimeSafepoint,
                        args: vec![activation, resume_kind, resume_point],
                        host_wait: None,
                    },
                    EffectBundle::default().with_safepoint(SafepointBehavior::Call),
                ),
            ],
            MirTerminator::new(
                MirTerminatorKind::Return { value: None },
                EffectBundle::default(),
            ),
        )
    }

    fn build_throw_resume_blocks(&mut self) -> Vec<MirBlock> {
        let mut blocks = Vec::with_capacity(self.throw_resume_targets.len());
        let targets: Vec<(u32, BlockId)> = self
            .throw_resume_targets
            .iter()
            .map(|(point, block_id)| (*point, *block_id))
            .collect();
        for (_resume_point, block_id) in targets {
            let activation = self.fresh_value();
            let reason = self.fresh_value();
            blocks.push(MirBlock::new(
                block_id,
                vec![
                    MirInstruction::new(
                        Some(activation),
                        MirInstructionKind::LoadArgument { index: 0 },
                        EffectBundle::default(),
                    ),
                    MirInstruction::new(
                        Some(reason),
                        MirInstructionKind::LoadArgument { index: 3 },
                        EffectBundle::default(),
                    ),
                    MirInstruction::new(
                        None,
                        MirInstructionKind::Call {
                            target: CallTarget::RuntimeHelper(self.config.settle_reject_helper),
                            abi: CallAbi::RuntimeSafepoint,
                            args: vec![activation, reason],
                            host_wait: None,
                        },
                        EffectBundle::default().with_safepoint(SafepointBehavior::Call),
                    ),
                ],
                MirTerminator::new(
                    MirTerminatorKind::Return { value: None },
                    EffectBundle::default(),
                ),
            ));
        }
        blocks
    }

    fn allocate_throw_resume_blocks(&mut self) {
        if !self.throw_resume_targets.is_empty() {
            return;
        }
        let points: Vec<u32> = self.resume_targets.keys().copied().collect();
        for resume_point in points {
            let block_id = self.fresh_block();
            self.throw_resume_targets.insert(resume_point, block_id);
        }
    }

    fn ensure_argument_value(
        &mut self,
        instructions: &mut Vec<MirInstruction>,
        index: usize,
    ) -> ValueId {
        for instruction in instructions.iter() {
            if let MirInstructionKind::LoadArgument {
                index: argument_index,
            } = instruction.kind
            {
                if argument_index == index {
                    return instruction
                        .result
                        .expect("verified load-argument instruction defines a result");
                }
            }
        }

        let value = self.fresh_value();
        instructions.insert(
            0,
            MirInstruction::new(
                Some(value),
                MirInstructionKind::LoadArgument { index },
                EffectBundle::default(),
            ),
        );
        value
    }

    fn build_block_rewrite_plan(
        &mut self,
        block: &MirBlock,
        extra_sources: Vec<ValueId>,
    ) -> BlockRewritePlan {
        let mut used_values = collect_block_operands(block);
        used_values.extend(extra_sources);

        let mut rewrite_plan = BlockRewritePlan::default();
        let mut reload_sources = BTreeMap::new();
        for value in used_values {
            if let Some(source) = self.reload_source_for_block_value(block.id, value) {
                reload_sources.insert(value, source);
            }
        }
        if reload_sources.is_empty() {
            return rewrite_plan;
        }

        let activation = self.fresh_value();
        rewrite_plan.prefix_instructions.push(MirInstruction::new(
            Some(activation),
            MirInstructionKind::LoadArgument { index: 0 },
            EffectBundle::default(),
        ));

        for (value, source) in reload_sources {
            match source {
                BlockReloadSource::ActivationArgument => {
                    rewrite_plan.rewritten_values.insert(value, activation);
                }
                BlockReloadSource::Spill(location) => {
                    let reloaded = self.fresh_value();
                    rewrite_plan.prefix_instructions.push(MirInstruction::new(
                        Some(reloaded),
                        MirInstructionKind::LoadLocation {
                            base: activation,
                            location,
                        },
                        EffectBundle::default(),
                    ));
                    rewrite_plan.rewritten_values.insert(value, reloaded);
                }
            }
        }

        rewrite_plan
    }

    fn reload_source_for_block_value(
        &self,
        block_id: BlockId,
        value: ValueId,
    ) -> Option<BlockReloadSource> {
        let mut plans = self
            .resume_regions
            .values()
            .filter(|plan| {
                plan.original_rewrite_blocks.contains(&block_id)
                    || plan.cloned_blocks.contains(&block_id)
            })
            .collect::<Vec<_>>();
        plans.sort_by_key(|plan| plan.region.len());
        for plan in plans {
            if value == plan.activation_value {
                return Some(BlockReloadSource::ActivationArgument);
            }
            if let Some(location) = plan.spills.get(&value).copied() {
                return Some(BlockReloadSource::Spill(location));
            }
        }
        None
    }

    fn fresh_spill_location(&mut self) -> MemoryLocation {
        let field = FieldId::new(self.next_spill_field);
        self.next_spill_field = self
            .next_spill_field
            .checked_add(1)
            .expect("spill field ids should remain within u32");
        MemoryLocation::Field(field)
    }

    fn fresh_block(&mut self) -> BlockId {
        let block = BlockId::new(self.next_block_id);
        self.next_block_id = self
            .next_block_id
            .checked_add(1)
            .expect("block ids should remain within u32");
        block
    }

    fn fresh_value(&mut self) -> ValueId {
        let value = ValueId::new(self.next_value_id);
        self.next_value_id = self
            .next_value_id
            .checked_add(1)
            .expect("value ids should remain within u32");
        value
    }

    fn error(&self, message: impl Into<String>) -> IrVerificationError {
        IrVerificationError {
            stage: IrStage::Mir,
            function: self.body.name.clone(),
            message: message.into(),
        }
    }
}

#[derive(Clone, Copy)]
enum ResumeDispatchFlavor {
    Normal,
    Throw,
}

struct DispatchValues {
    resume_kind: ValueId,
    resume_point: ValueId,
    initial_kind: ValueId,
    is_initial: ValueId,
    normal_kind: ValueId,
    is_normal: ValueId,
    throw_kind: ValueId,
    is_throw: ValueId,
}

impl DispatchValues {
    fn allocate(builder: &mut AsyncSplitBuilder<'_>) -> Self {
        Self {
            resume_kind: builder.fresh_value(),
            resume_point: builder.fresh_value(),
            initial_kind: builder.fresh_value(),
            is_initial: builder.fresh_value(),
            normal_kind: builder.fresh_value(),
            is_normal: builder.fresh_value(),
            throw_kind: builder.fresh_value(),
            is_throw: builder.fresh_value(),
        }
    }
}

fn attach_debug_site(
    mut instruction: MirInstruction,
    debug_site: Option<DebugSite>,
) -> MirInstruction {
    if let Some(debug_site) = debug_site {
        instruction = instruction.with_debug_site(debug_site);
    }
    instruction
}

fn block_map(function: &MirFunction) -> BTreeMap<BlockId, &MirBlock> {
    function
        .blocks
        .iter()
        .map(|block| (block.id, block))
        .collect()
}

fn reachable_region(entry: BlockId, blocks: &BTreeMap<BlockId, &MirBlock>) -> BTreeSet<BlockId> {
    let mut stack = vec![entry];
    let mut visited = BTreeSet::new();
    while let Some(block_id) = stack.pop() {
        if !visited.insert(block_id) {
            continue;
        }
        let block = blocks
            .get(&block_id)
            .expect("reachable region only walks known blocks");
        match block.terminator.kind {
            MirTerminatorKind::Jump { target, .. } => stack.push(target),
            MirTerminatorKind::Branch {
                then_target,
                else_target,
                ..
            } => {
                stack.push(then_target);
                stack.push(else_target);
            }
            MirTerminatorKind::Return { .. } | MirTerminatorKind::Throw { .. } => {}
        }
    }
    visited
}

fn collect_region_definitions(
    region: &BTreeSet<BlockId>,
    blocks: &BTreeMap<BlockId, &MirBlock>,
) -> BTreeSet<ValueId> {
    let mut defs = BTreeSet::new();
    for block_id in region {
        let block = blocks
            .get(block_id)
            .expect("definition collection only walks known blocks");
        for instruction in &block.instructions {
            if let Some(result) = instruction.result {
                defs.insert(result);
            }
        }
    }
    defs
}

fn collect_region_free_values(
    region: &BTreeSet<BlockId>,
    region_defs: &BTreeSet<ValueId>,
    blocks: &BTreeMap<BlockId, &MirBlock>,
) -> BTreeSet<ValueId> {
    let mut free = BTreeSet::new();
    for block_id in region {
        let block = blocks
            .get(block_id)
            .expect("free-value collection only walks known blocks");
        let mut operands = Vec::new();
        for instruction in &block.instructions {
            instruction.visit_operands(|value| operands.push(value));
        }
        block
            .terminator
            .visit_operands(|value| operands.push(value));
        for operand in operands {
            if !region_defs.contains(&operand) {
                free.insert(operand);
            }
        }
    }
    free
}

fn collect_predecessors(function: &MirFunction) -> BTreeMap<BlockId, BTreeSet<BlockId>> {
    let mut predecessors = function
        .blocks
        .iter()
        .map(|block| (block.id, BTreeSet::new()))
        .collect::<BTreeMap<_, _>>();
    for block in &function.blocks {
        match block.terminator.kind {
            MirTerminatorKind::Jump { target, .. } => {
                predecessors.entry(target).or_default().insert(block.id);
            }
            MirTerminatorKind::Branch {
                then_target,
                else_target,
                ..
            } => {
                predecessors
                    .entry(then_target)
                    .or_default()
                    .insert(block.id);
                predecessors
                    .entry(else_target)
                    .or_default()
                    .insert(block.id);
            }
            MirTerminatorKind::Return { .. } | MirTerminatorKind::Throw { .. } => {}
        }
    }
    predecessors
}

fn external_region_predecessors(
    block_id: BlockId,
    plan: &ResumeRegionPlan,
    region: &BTreeSet<BlockId>,
    predecessors: &BTreeMap<BlockId, BTreeSet<BlockId>>,
) -> Vec<BlockId> {
    predecessors
        .get(&block_id)
        .into_iter()
        .flatten()
        .copied()
        .filter(|predecessor| !region.contains(predecessor))
        .filter(|predecessor| {
            !(block_id == plan.continuation_target && *predecessor == plan.await_block)
        })
        .collect()
}

fn add_overlap_clone_roots(
    roots: &mut BTreeSet<BlockId>,
    plan: &ResumeRegionPlan,
    overlap: &BTreeSet<BlockId>,
    predecessors: &BTreeMap<BlockId, BTreeSet<BlockId>>,
) {
    for &block_id in overlap {
        let enters_from_await = block_id == plan.continuation_target
            && predecessors
                .get(&block_id)
                .into_iter()
                .flatten()
                .any(|predecessor| *predecessor == plan.await_block);
        let enters_from_unique_region = predecessors
            .get(&block_id)
            .into_iter()
            .flatten()
            .any(|predecessor| plan.region.contains(predecessor) && !overlap.contains(predecessor));
        if enters_from_await || enters_from_unique_region {
            roots.insert(block_id);
        }
    }
}

fn minimize_clone_roots(
    roots: BTreeSet<BlockId>,
    region: &BTreeSet<BlockId>,
    blocks: &BTreeMap<BlockId, &MirBlock>,
) -> Vec<BlockId> {
    let roots = roots.into_iter().collect::<Vec<_>>();
    let mut minimized = Vec::new();
    for &candidate in &roots {
        let covered_by_other = roots.iter().copied().any(|other| {
            other != candidate
                && reachable_region_within(other, region, blocks).contains(&candidate)
        });
        if !covered_by_other {
            minimized.push(candidate);
        }
    }
    minimized
}

fn reachable_region_within(
    entry: BlockId,
    allowed_region: &BTreeSet<BlockId>,
    blocks: &BTreeMap<BlockId, &MirBlock>,
) -> BTreeSet<BlockId> {
    let mut stack = vec![entry];
    let mut visited = BTreeSet::new();
    while let Some(block_id) = stack.pop() {
        if !allowed_region.contains(&block_id) || !visited.insert(block_id) {
            continue;
        }
        let block = blocks
            .get(&block_id)
            .expect("region clone planning only walks known blocks");
        match block.terminator.kind {
            MirTerminatorKind::Jump { target, .. } => stack.push(target),
            MirTerminatorKind::Branch {
                then_target,
                else_target,
                ..
            } => {
                stack.push(then_target);
                stack.push(else_target);
            }
            MirTerminatorKind::Return { .. } | MirTerminatorKind::Throw { .. } => {}
        }
    }
    visited
}

fn reachable_clone_region_with_frontiers(
    entry: BlockId,
    allowed_region: &BTreeSet<BlockId>,
    blocks: &BTreeMap<BlockId, &MirBlock>,
    frontier_blocks: &BTreeSet<BlockId>,
) -> BTreeSet<BlockId> {
    let mut stack = vec![entry];
    let mut visited = BTreeSet::new();
    while let Some(block_id) = stack.pop() {
        if !allowed_region.contains(&block_id)
            || frontier_blocks.contains(&block_id)
            || !visited.insert(block_id)
        {
            continue;
        }
        let block = blocks
            .get(&block_id)
            .expect("clone frontier planning only walks known blocks");
        match block.terminator.kind {
            MirTerminatorKind::Jump { target, .. } => stack.push(target),
            MirTerminatorKind::Branch {
                then_target,
                else_target,
                ..
            } => {
                stack.push(then_target);
                stack.push(else_target);
            }
            MirTerminatorKind::Return { .. } | MirTerminatorKind::Throw { .. } => {}
        }
    }
    visited
}

fn collect_block_operands(block: &MirBlock) -> Vec<ValueId> {
    let mut operands = Vec::new();
    for instruction in &block.instructions {
        instruction.visit_operands(|value| operands.push(value));
    }
    block
        .terminator
        .visit_operands(|value| operands.push(value));
    operands
}

fn resolve_rewritten_value(value: ValueId, rewrites: &BTreeMap<ValueId, ValueId>) -> ValueId {
    rewrites.get(&value).copied().unwrap_or(value)
}

fn rewrite_instruction_operands(
    instruction: &MirInstruction,
    rewrites: &BTreeMap<ValueId, ValueId>,
) -> MirInstruction {
    let mut rewritten = instruction.clone();
    match &mut rewritten.kind {
        MirInstructionKind::BinaryI32 { lhs, rhs, .. } => {
            *lhs = resolve_rewritten_value(*lhs, rewrites);
            *rhs = resolve_rewritten_value(*rhs, rewrites);
        }
        MirInstructionKind::BinaryF64 { lhs, rhs, .. }
        | MirInstructionKind::CompareF64 { lhs, rhs, .. } => {
            *lhs = resolve_rewritten_value(*lhs, rewrites);
            *rhs = resolve_rewritten_value(*rhs, rewrites);
        }
        MirInstructionKind::NegF64 { value }
        | MirInstructionKind::TruthyF64 { value }
        | MirInstructionKind::ToInt32F64 { value }
        | MirInstructionKind::I32ToF64 { value }
        | MirInstructionKind::U32ToF64 { value } => {
            *value = resolve_rewritten_value(*value, rewrites);
        }
        MirInstructionKind::RefineValue { value, .. } => {
            *value = resolve_rewritten_value(*value, rewrites);
        }
        MirInstructionKind::RefineCallTarget { value, .. } => {
            *value = resolve_rewritten_value(*value, rewrites);
        }
        MirInstructionKind::CheckBounds { index, length } => {
            *index = resolve_rewritten_value(*index, rewrites);
            *length = resolve_rewritten_value(*length, rewrites);
        }
        MirInstructionKind::MergeValue { inputs } => {
            for (_, value) in inputs {
                *value = resolve_rewritten_value(*value, rewrites);
            }
        }
        MirInstructionKind::LoadLocation { base, .. } => {
            *base = resolve_rewritten_value(*base, rewrites);
        }
        MirInstructionKind::StoreLocation { base, value, .. } => {
            *base = resolve_rewritten_value(*base, rewrites);
            *value = resolve_rewritten_value(*value, rewrites);
        }
        MirInstructionKind::CreateClosure {
            environment,
            realm,
            home_object,
            ..
        } => {
            *environment = environment.map(|value| resolve_rewritten_value(value, rewrites));
            *realm = resolve_rewritten_value(*realm, rewrites);
            *home_object = home_object.map(|value| resolve_rewritten_value(value, rewrites));
        }
        MirInstructionKind::CreateAsyncActivation {
            environment,
            result_promise,
            realm,
            receiver,
            ..
        } => {
            *environment = environment.map(|value| resolve_rewritten_value(value, rewrites));
            *result_promise = resolve_rewritten_value(*result_promise, rewrites);
            *realm = resolve_rewritten_value(*realm, rewrites);
            *receiver = resolve_rewritten_value(*receiver, rewrites);
        }
        MirInstructionKind::CreateGeneratorObject {
            environment,
            realm,
            receiver,
            ..
        } => {
            *environment = environment.map(|value| resolve_rewritten_value(value, rewrites));
            *realm = resolve_rewritten_value(*realm, rewrites);
            *receiver = resolve_rewritten_value(*receiver, rewrites);
        }
        MirInstructionKind::Await {
            activation,
            awaited,
            ..
        } => {
            *activation = resolve_rewritten_value(*activation, rewrites);
            *awaited = resolve_rewritten_value(*awaited, rewrites);
        }
        MirInstructionKind::Yield {
            generator, value, ..
        } => {
            *generator = resolve_rewritten_value(*generator, rewrites);
            *value = resolve_rewritten_value(*value, rewrites);
        }
        MirInstructionKind::Call { target, args, .. } => {
            if let CallTarget::Indirect(value) = target {
                *value = resolve_rewritten_value(*value, rewrites);
            }
            for argument in args {
                *argument = resolve_rewritten_value(*argument, rewrites);
            }
        }
        MirInstructionKind::LoadArgument { .. }
        | MirInstructionKind::ConstantI32(_)
        | MirInstructionKind::ConstantF64(_)
        | MirInstructionKind::MaterializeEnvironment { .. }
        | MirInstructionKind::Allocate { .. } => {}
    }
    rewritten
}

fn rewrite_terminator_operands(
    terminator: &MirTerminator,
    rewrites: &BTreeMap<ValueId, ValueId>,
) -> MirTerminator {
    let mut rewritten = terminator.clone();
    match &mut rewritten.kind {
        MirTerminatorKind::Branch { condition, .. } => {
            *condition = resolve_rewritten_value(*condition, rewrites);
        }
        MirTerminatorKind::Return { value } => {
            *value = value.map(|value| resolve_rewritten_value(value, rewrites));
        }
        MirTerminatorKind::Throw { value } => {
            *value = resolve_rewritten_value(*value, rewrites);
        }
        MirTerminatorKind::Jump { .. } => {}
    }
    rewritten
}

fn clone_block_for_async_region(
    block: &MirBlock,
    block_map: &BTreeMap<BlockId, BlockId>,
    value_map: &BTreeMap<ValueId, ValueId>,
    root_preheader: Option<BlockId>,
    await_block: BlockId,
    clone_root_targets: &BTreeMap<BlockId, BlockId>,
) -> MirBlock {
    let mut instructions = Vec::with_capacity(block.instructions.len());
    for instruction in &block.instructions {
        let mut cloned = rewrite_instruction_operands(instruction, value_map);
        cloned.result = instruction.result.map(|result| {
            *value_map
                .get(&result)
                .expect("cloned region results should have fresh value ids")
        });
        if let MirInstructionKind::MergeValue { inputs } = &mut cloned.kind {
            for (predecessor, _value) in inputs {
                if let Some(mapped) = block_map.get(predecessor).copied() {
                    *predecessor = mapped;
                } else if *predecessor == await_block {
                    if let Some(preheader) = root_preheader {
                        *predecessor = preheader;
                    }
                }
            }
        }
        instructions.push(cloned);
    }

    let mut terminator = rewrite_terminator_operands(&block.terminator, value_map);
    match &mut terminator.kind {
        MirTerminatorKind::Jump { target, .. } => {
            if let Some(mapped) = block_map.get(target).copied() {
                *target = mapped;
            } else if let Some(cloned_root) = clone_root_targets.get(target).copied() {
                *target = cloned_root;
            }
        }
        MirTerminatorKind::Branch {
            then_target,
            else_target,
            ..
        } => {
            if let Some(mapped) = block_map.get(then_target).copied() {
                *then_target = mapped;
            } else if let Some(cloned_root) = clone_root_targets.get(then_target).copied() {
                *then_target = cloned_root;
            }
            if let Some(mapped) = block_map.get(else_target).copied() {
                *else_target = mapped;
            } else if let Some(cloned_root) = clone_root_targets.get(else_target).copied() {
                *else_target = cloned_root;
            }
        }
        MirTerminatorKind::Return { .. } | MirTerminatorKind::Throw { .. } => {}
    }

    MirBlock::new(block_map[&block.id], instructions, terminator)
}

fn next_spill_field(config: &AsyncSplitConfig) -> u32 {
    config
        .captured_arguments
        .iter()
        .filter_map(|capture| match capture.location {
            MemoryLocation::Field(field) => Some(field.raw()),
            MemoryLocation::EnvironmentSlot(_)
            | MemoryLocation::PrototypeVersionToken(_)
            | MemoryLocation::DescriptorVersionToken(_) => None,
        })
        .max()
        .map(|field| field.saturating_add(1))
        .unwrap_or(0)
}

fn next_block_id(function: &MirFunction) -> u32 {
    function
        .blocks
        .iter()
        .map(|block| block.id.raw())
        .max()
        .unwrap_or(0)
        .checked_add(1)
        .expect("block ids should remain within u32")
}

fn next_value_id(function: &MirFunction) -> u32 {
    function
        .blocks
        .iter()
        .flat_map(|block| {
            block
                .instructions
                .iter()
                .filter_map(|instruction| instruction.result)
        })
        .map(ValueId::raw)
        .max()
        .unwrap_or(0)
        .checked_add(1)
        .expect("value ids should remain within u32")
}
