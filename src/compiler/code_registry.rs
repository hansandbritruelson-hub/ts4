use std::collections::{BTreeMap, BTreeSet};

use crate::runtime::gc::aot_stack_map_registry::{
    AotCodeRangeRecord, CodeDebugRecord, PublishedAotImage, SymbolizedFrame, UnwindRecord,
    decode_unwind_records,
};

use super::backend_plan::BackendPlanError;
use super::code_install::{CodeLinkResolver, InstalledAotImage, InstalledJitFragment};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AotFunctionSymbol {
    pub image_id: u64,
    pub function_id: u32,
    pub begin_offset: u32,
    pub end_offset: u32,
    pub entry_address: usize,
    pub debug_record_id: u32,
    pub unwind_record_id: u32,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct JitFragmentSymbol {
    pub image_id: u64,
    pub fragment_id: u32,
    pub function_id: u32,
    pub begin_offset: u32,
    pub end_offset: u32,
    pub entry_address: usize,
    pub debug_record_id: u32,
    pub unwind_record_id: u32,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct RegisteredUnwindRecord {
    image_id: u64,
    record: UnwindRecord,
}

#[derive(Debug, Default)]
pub struct CodeSymbolRegistry {
    aot_images: BTreeMap<u64, InstalledAotImage>,
    aot_symbols: BTreeMap<u32, AotFunctionSymbol>,
    jit_fragments: BTreeMap<u32, InstalledJitFragment>,
    jit_symbols: BTreeMap<u32, JitFragmentSymbol>,
    jit_fragments_by_image: BTreeMap<u64, u32>,
    debug_record_images: BTreeMap<u32, u64>,
    debug_records_by_image: BTreeMap<u64, Vec<u32>>,
    unwind_records: BTreeMap<u32, RegisteredUnwindRecord>,
    unwind_records_by_image: BTreeMap<u64, Vec<u32>>,
}

impl CodeSymbolRegistry {
    pub fn insert_aot_image(&mut self, image: InstalledAotImage) -> Result<(), BackendPlanError> {
        let image_id = image.published().image_id();
        if self.aot_images.contains_key(&image_id)
            || self.jit_fragments_by_image.contains_key(&image_id)
        {
            return Err(code_registry_error(format!(
                "code symbol registry already contains image {}",
                image_id
            )));
        }

        let mut seen_function_ids = BTreeSet::new();
        let mut symbols = Vec::with_capacity(image.functions().len());
        let unwind_records = decode_unwind_records(
            image.published().image().unwind_image.as_deref(),
        )
        .map_err(|error| {
            code_registry_error(format!(
                "installed AOT image {} carries invalid unwind metadata: {}",
                image_id, error
            ))
        })?;
        let mut registered_unwind_records = Vec::with_capacity(unwind_records.len());
        let mut debug_record_ids = Vec::with_capacity(image.functions().len());
        for function in image.functions() {
            if !seen_function_ids.insert(function.function_id) {
                return Err(code_registry_error(format!(
                    "installed AOT image {} defines duplicate function symbol {}",
                    image_id, function.function_id
                )));
            }
            if self.aot_symbols.contains_key(&function.function_id) {
                return Err(code_registry_error(format!(
                    "code symbol registry already contains AOT function {}",
                    function.function_id
                )));
            }
            let range = find_code_range(image.published().image(), function.function_id)
                .ok_or_else(|| {
                    code_registry_error(format!(
                    "installed AOT image {} is missing published range metadata for function {}",
                    image_id, function.function_id
                ))
                })?;
            let debug_record_id = find_debug_record_id(
                image.published().image(),
                function.function_id,
            )
            .ok_or_else(|| {
                code_registry_error(format!(
                    "installed AOT image {} is missing published debug metadata for function {}",
                    image_id, function.function_id
                ))
            })?;
            if self.debug_record_images.contains_key(&debug_record_id)
                || debug_record_ids.contains(&debug_record_id)
            {
                return Err(code_registry_error(format!(
                    "code symbol registry already contains debug record {}",
                    debug_record_id
                )));
            }
            debug_record_ids.push(debug_record_id);
            symbols.push(AotFunctionSymbol {
                image_id,
                function_id: function.function_id,
                begin_offset: function.begin_offset,
                end_offset: function.end_offset,
                entry_address: function.entry_address,
                debug_record_id,
                unwind_record_id: range.unwind_record_id,
            });
        }
        for record in unwind_records {
            if self.unwind_records.contains_key(&record.unwind_record_id)
                || registered_unwind_records
                    .iter()
                    .any(|candidate: &RegisteredUnwindRecord| {
                        candidate.record.unwind_record_id == record.unwind_record_id
                    })
            {
                return Err(code_registry_error(format!(
                    "code symbol registry already contains unwind record {}",
                    record.unwind_record_id
                )));
            }
            registered_unwind_records.push(RegisteredUnwindRecord { image_id, record });
        }

        for symbol in symbols {
            self.aot_symbols.insert(symbol.function_id, symbol);
        }
        for debug_record_id in debug_record_ids.iter().copied() {
            self.debug_record_images.insert(debug_record_id, image_id);
        }
        if !debug_record_ids.is_empty() {
            self.debug_records_by_image
                .insert(image_id, debug_record_ids);
        }
        let unwind_record_ids = registered_unwind_records
            .iter()
            .map(|record| record.record.unwind_record_id)
            .collect::<Vec<_>>();
        for record in registered_unwind_records {
            self.unwind_records
                .insert(record.record.unwind_record_id, record);
        }
        if !unwind_record_ids.is_empty() {
            self.unwind_records_by_image
                .insert(image_id, unwind_record_ids);
        }
        self.aot_images.insert(image_id, image);
        Ok(())
    }

    pub fn insert_jit_fragment(
        &mut self,
        fragment: InstalledJitFragment,
    ) -> Result<(), BackendPlanError> {
        let fragment_id = fragment.fragment_id();
        let image_id = fragment.published().image_id();
        if self.jit_fragments.contains_key(&fragment_id) {
            return Err(code_registry_error(format!(
                "code symbol registry already contains JIT fragment {}",
                fragment_id
            )));
        }
        if self.aot_images.contains_key(&image_id)
            || self.jit_fragments_by_image.contains_key(&image_id)
        {
            return Err(code_registry_error(format!(
                "code symbol registry already contains image {}",
                image_id
            )));
        }

        let function = fragment.function();
        let unwind_records = decode_unwind_records(
            fragment.published().image().unwind_image.as_deref(),
        )
        .map_err(|error| {
            code_registry_error(format!(
                "installed JIT fragment {} carries invalid unwind metadata: {}",
                fragment_id, error
            ))
        })?;
        let range = find_code_range(fragment.published().image(), function.function_id)
            .ok_or_else(|| {
                code_registry_error(format!(
                    "installed JIT fragment {} is missing published range metadata for function {}",
                    fragment_id, function.function_id
                ))
            })?;
        let debug_record_id = find_debug_record_id(
            fragment.published().image(),
            function.function_id,
        )
        .ok_or_else(|| {
            code_registry_error(format!(
                "installed JIT fragment {} is missing published debug metadata for function {}",
                fragment_id, function.function_id
            ))
        })?;
        if self.debug_record_images.contains_key(&debug_record_id) {
            return Err(code_registry_error(format!(
                "code symbol registry already contains debug record {}",
                debug_record_id
            )));
        }
        let symbol = JitFragmentSymbol {
            image_id,
            fragment_id,
            function_id: function.function_id,
            begin_offset: function.begin_offset,
            end_offset: function.end_offset,
            entry_address: function.entry_address,
            debug_record_id,
            unwind_record_id: range.unwind_record_id,
        };
        let mut registered_unwind_records = Vec::with_capacity(unwind_records.len());
        for record in unwind_records {
            if self.unwind_records.contains_key(&record.unwind_record_id)
                || registered_unwind_records
                    .iter()
                    .any(|candidate: &RegisteredUnwindRecord| {
                        candidate.record.unwind_record_id == record.unwind_record_id
                    })
            {
                return Err(code_registry_error(format!(
                    "code symbol registry already contains unwind record {}",
                    record.unwind_record_id
                )));
            }
            registered_unwind_records.push(RegisteredUnwindRecord { image_id, record });
        }

        self.jit_symbols.insert(fragment_id, symbol);
        self.jit_fragments_by_image.insert(image_id, fragment_id);
        self.debug_record_images.insert(debug_record_id, image_id);
        self.debug_records_by_image
            .insert(image_id, vec![debug_record_id]);
        let unwind_record_ids = registered_unwind_records
            .iter()
            .map(|record| record.record.unwind_record_id)
            .collect::<Vec<_>>();
        for record in registered_unwind_records {
            self.unwind_records
                .insert(record.record.unwind_record_id, record);
        }
        if !unwind_record_ids.is_empty() {
            self.unwind_records_by_image
                .insert(image_id, unwind_record_ids);
        }
        self.jit_fragments.insert(fragment_id, fragment);
        Ok(())
    }

    pub fn resolve_aot_function(&self, function_id: u32) -> Option<&AotFunctionSymbol> {
        self.aot_symbols.get(&function_id)
    }

    pub fn resolve_jit_fragment(&self, fragment_id: u32) -> Option<&JitFragmentSymbol> {
        self.jit_symbols.get(&fragment_id)
    }

    pub fn remove_aot_image(&mut self, image_id: u64) -> Option<InstalledAotImage> {
        let image = self.aot_images.remove(&image_id)?;
        for function in image.functions() {
            self.aot_symbols.remove(&function.function_id);
        }
        if let Some(debug_record_ids) = self.debug_records_by_image.remove(&image_id) {
            for debug_record_id in debug_record_ids {
                self.debug_record_images.remove(&debug_record_id);
            }
        }
        if let Some(unwind_record_ids) = self.unwind_records_by_image.remove(&image_id) {
            for unwind_record_id in unwind_record_ids {
                self.unwind_records.remove(&unwind_record_id);
            }
        }
        Some(image)
    }

    pub fn remove_jit_fragment(&mut self, fragment_id: u32) -> Option<InstalledJitFragment> {
        let fragment = self.jit_fragments.remove(&fragment_id)?;
        let image_id = fragment.published().image_id();
        self.jit_symbols.remove(&fragment_id);
        self.jit_fragments_by_image
            .retain(|_, registered_fragment_id| *registered_fragment_id != fragment_id);
        if let Some(debug_record_ids) = self.debug_records_by_image.remove(&image_id) {
            for debug_record_id in debug_record_ids {
                self.debug_record_images.remove(&debug_record_id);
            }
        }
        if let Some(unwind_record_ids) = self.unwind_records_by_image.remove(&image_id) {
            for unwind_record_id in unwind_record_ids {
                self.unwind_records.remove(&unwind_record_id);
            }
        }
        Some(fragment)
    }

    pub fn remove_image(&mut self, image_id: u64) -> bool {
        if self.remove_aot_image(image_id).is_some() {
            return true;
        }
        let Some(fragment_id) = self.jit_fragments_by_image.get(&image_id).copied() else {
            return false;
        };
        self.remove_jit_fragment(fragment_id).is_some()
    }

    pub fn aot_image_count(&self) -> usize {
        self.aot_images.len()
    }

    pub fn jit_fragment_count(&self) -> usize {
        self.jit_fragments.len()
    }

    pub fn lookup_debug_record(&self, debug_record_id: u32) -> Option<&CodeDebugRecord> {
        let image_id = *self.debug_record_images.get(&debug_record_id)?;
        self.aot_images
            .get(&image_id)
            .and_then(|image| image.published().find_debug_record_by_id(debug_record_id))
            .or_else(|| {
                self.jit_fragments_by_image
                    .get(&image_id)
                    .and_then(|fragment_id| {
                        self.jit_fragments.get(fragment_id).and_then(|fragment| {
                            fragment
                                .published()
                                .find_debug_record_by_id(debug_record_id)
                        })
                    })
            })
    }

    pub fn lookup_unwind_record(&self, unwind_record_id: u32) -> Option<&UnwindRecord> {
        self.unwind_records
            .get(&unwind_record_id)
            .map(|record| &record.record)
    }

    pub fn symbolize_pc(&self, pc: usize) -> Option<SymbolizedFrame> {
        self.aot_images
            .values()
            .find_map(|image| image.published().symbolize_pc(pc))
            .or_else(|| {
                self.jit_fragments
                    .values()
                    .find_map(|fragment| fragment.published().symbolize_pc(pc))
            })
    }
}

impl CodeLinkResolver for CodeSymbolRegistry {
    fn resolve_aot_function_entry(&self, function_id: u32) -> Option<usize> {
        self.resolve_aot_function(function_id)
            .map(|symbol| symbol.entry_address)
    }

    fn resolve_jit_fragment_entry(&self, fragment_id: u32) -> Option<usize> {
        self.resolve_jit_fragment(fragment_id)
            .map(|symbol| symbol.entry_address)
    }

    fn resolve_unwind_record(&self, record_id: u32) -> Option<usize> {
        let image_id = self.unwind_records.get(&record_id)?.image_id;
        self.aot_images
            .get(&image_id)
            .and_then(|image| {
                image
                    .published()
                    .unwind_record_address(record_id)
                    .ok()
                    .flatten()
            })
            .or_else(|| {
                self.jit_fragments_by_image
                    .get(&image_id)
                    .and_then(|fragment_id| {
                        self.jit_fragments.get(fragment_id).and_then(|fragment| {
                            fragment
                                .published()
                                .unwind_record_address(record_id)
                                .ok()
                                .flatten()
                        })
                    })
            })
    }

    fn resolve_debug_record(&self, record_id: u32) -> Option<usize> {
        let image_id = *self.debug_record_images.get(&record_id)?;
        self.aot_images
            .get(&image_id)
            .and_then(|image| image.published().debug_record_address(record_id))
            .or_else(|| {
                self.jit_fragments_by_image
                    .get(&image_id)
                    .and_then(|fragment_id| {
                        self.jit_fragments.get(fragment_id).and_then(|fragment| {
                            fragment.published().debug_record_address(record_id)
                        })
                    })
            })
    }
}

fn code_registry_error(message: impl Into<String>) -> BackendPlanError {
    BackendPlanError::CodeRegistry(message.into())
}

fn find_code_range(image: &PublishedAotImage, function_id: u32) -> Option<&AotCodeRangeRecord> {
    image
        .code_ranges
        .iter()
        .find(|range| range.function_id == function_id)
}

fn find_debug_record_id(image: &PublishedAotImage, function_id: u32) -> Option<u32> {
    image
        .debug_records
        .iter()
        .find(|record| record.function_id == function_id)
        .map(|record| record.debug_record_id)
}
