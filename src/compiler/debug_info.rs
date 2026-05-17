use super::backend_plan::BackendPlanError;
use super::ir::{DebugFrame, LoweringOrigin, MirFunction};
use crate::runtime::gc::aot_stack_map_registry::{
    CodeDebugFrame, CodeDebugLocation, CodeDebugRecord, CodeInlineFrame,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DebugOriginCodeOffset {
    pub origin: LoweringOrigin,
    pub code_offset: u32,
}

impl DebugOriginCodeOffset {
    pub const fn new(origin: LoweringOrigin, code_offset: u32) -> Self {
        Self {
            origin,
            code_offset,
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub struct MirDebugRecordDerivation<'a> {
    pub function_id: u32,
    pub function: &'a MirFunction,
    pub origin_offsets: &'a [DebugOriginCodeOffset],
}

impl<'a> MirDebugRecordDerivation<'a> {
    pub const fn new(
        function_id: u32,
        function: &'a MirFunction,
        origin_offsets: &'a [DebugOriginCodeOffset],
    ) -> Self {
        Self {
            function_id,
            function,
            origin_offsets,
        }
    }
}

pub fn derive_debug_record_from_mir(
    function: &MirFunction,
    seed: &CodeDebugRecord,
    known_records: &[CodeDebugRecord],
    origin_offsets: &[DebugOriginCodeOffset],
) -> Result<CodeDebugRecord, BackendPlanError> {
    let entry_offset = seed.locations.first().ok_or_else(|| {
        BackendPlanError::InvalidLayout(format!(
            "debug record {} must carry at least one seed location",
            seed.debug_record_id
        ))
    })?;
    let default_frame = record_frame(seed);
    let mut derived_locations = Vec::new();

    for origin_offset in origin_offsets {
        let Some(debug_site) = debug_site_for_origin(function, origin_offset.origin) else {
            continue;
        };

        let leaf_frame = resolve_debug_frame(&debug_site.frame, seed, known_records)?;
        let mut location = CodeDebugLocation::new(
            origin_offset.code_offset,
            debug_site.location.line,
            debug_site.location.column,
        );
        if leaf_frame != default_frame {
            location = location.with_frame(leaf_frame);
        }
        for inline_frame in &debug_site.inline_stack {
            location = location.with_inline_frame(CodeInlineFrame::new(
                resolve_debug_frame(&inline_frame.frame, seed, known_records)?,
                inline_frame.call_site.line,
                inline_frame.call_site.column,
            ));
        }
        derived_locations.push(location);
    }

    if derived_locations.is_empty() {
        return Err(BackendPlanError::InvalidLayout(format!(
            "function {} emitted no derivable debug locations from MIR debug sites",
            function.name
        )));
    }

    derived_locations.sort_by_key(|location| location.code_offset);
    let mut deduped_locations: Vec<CodeDebugLocation> = Vec::with_capacity(derived_locations.len());
    for location in derived_locations {
        if let Some(previous) = deduped_locations.last() {
            if previous.code_offset == location.code_offset {
                if previous != &location {
                    return Err(BackendPlanError::InvalidLayout(format!(
                        "function {} maps conflicting MIR debug sites to code offset {}",
                        function.name, location.code_offset
                    )));
                }
                continue;
            }
        }
        deduped_locations.push(location);
    }

    if deduped_locations
        .first()
        .map(|location| location.code_offset != entry_offset.code_offset)
        .unwrap_or(true)
    {
        return Err(BackendPlanError::InvalidLayout(format!(
            "function {} debug lowering must publish an entry location at code offset {}",
            function.name, entry_offset.code_offset
        )));
    }

    Ok(CodeDebugRecord {
        debug_record_id: seed.debug_record_id,
        function_id: seed.function_id,
        function_name: seed.function_name.clone(),
        source_name: seed.source_name.clone(),
        owner_script_id: seed.owner_script_id,
        locations: deduped_locations,
    })
}

fn debug_site_for_origin(
    function: &MirFunction,
    origin: LoweringOrigin,
) -> Option<&super::ir::DebugSite> {
    let block = function
        .blocks
        .iter()
        .find(|block| block.id == origin.block)?;
    match origin.operation_index {
        Some(index) => block.instructions.get(index)?.debug_site.as_ref(),
        None => block.terminator.debug_site.as_ref(),
    }
}

fn record_frame(record: &CodeDebugRecord) -> CodeDebugFrame {
    CodeDebugFrame::new(record.function_name.clone(), record.source_name.clone())
        .with_function_id(record.function_id)
        .with_debug_record_id(record.debug_record_id)
        .with_owner_script_id(record.owner_script_id)
}

fn resolve_debug_frame(
    frame: &DebugFrame,
    seed: &CodeDebugRecord,
    known_records: &[CodeDebugRecord],
) -> Result<CodeDebugFrame, BackendPlanError> {
    if frame.debug_record_id == Some(seed.debug_record_id)
        || frame.function_name == seed.function_name
    {
        return Ok(record_frame(seed));
    }

    if let Some(debug_record_id) = frame.debug_record_id {
        let record = known_records
            .iter()
            .find(|record| record.debug_record_id == debug_record_id)
            .ok_or_else(|| {
                BackendPlanError::InvalidLayout(format!(
                    "missing debug metadata for inline frame record {} ({})",
                    debug_record_id, frame.function_name
                ))
            })?;
        return Ok(record_frame(record));
    }

    let record = known_records
        .iter()
        .find(|record| record.function_name == frame.function_name)
        .ok_or_else(|| {
            BackendPlanError::InvalidLayout(format!(
                "missing debug metadata for inline frame {} without a debug record id",
                frame.function_name
            ))
        })?;
    Ok(record_frame(record))
}
