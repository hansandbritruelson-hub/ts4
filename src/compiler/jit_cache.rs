use std::collections::BTreeMap;
use std::fmt;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};

use crate::compatibility::{CURRENT_IR_COMPATIBILITY_VERSION, CURRENT_METADATA_LAYOUT_VERSION};
use crate::frontend::ParseGoal;
use crate::runtime::gc::aot_stack_map_registry::{
    AotCodeRangeRecord, AotImageRegistry, CodeDebugRecord, LookupResult, OwnedPublishedAotImage,
    SafepointRecord, SymbolizedFrame,
};

use super::backend_plan::{AotImageFunction, BackendPlanError};
use super::code_install::{
    CodeLinkResolver, InstalledJitFragment, MachineCodeSection,
    install_jit_fragment_with_mir_debug, install_linked_jit_fragment_with_mir_debug,
};
use super::code_registry::JitFragmentSymbol;
use super::debug_info::MirDebugRecordDerivation;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum JitFragmentKind {
    DirectEval,
    IndirectEval,
    FunctionConstructor,
    GeneratedModule,
}

pub type JitParseGoal = ParseGoal;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum JitOptimizationTier {
    Cold,
    Hot,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct JitSemanticKey {
    pub fragment_kind: JitFragmentKind,
    pub realm_id: u64,
    pub parse_goal: JitParseGoal,
    pub strict_mode: bool,
    pub source_hash: u64,
    pub environment_shape_id: Option<u64>,
    pub global_shape_id: Option<u64>,
    pub loader_id: Option<u64>,
    pub loader_conditions_hash: Option<u64>,
    pub function_parameter_signature_hash: Option<u64>,
    pub metadata_layout_version: u32,
    pub ir_compatibility_version: u32,
    pub optimization_tier: JitOptimizationTier,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum JitCacheInvalidation {
    Realm(u64),
    EnvironmentShape(u64),
    GlobalShape(u64),
    Loader(u64),
    LoaderConditions(u64),
    MetadataLayoutVersionMismatch(u32),
    IrCompatibilityVersionMismatch(u32),
    OptimizationTier(JitOptimizationTier),
}

impl JitCacheInvalidation {
    fn matches(self, key: &JitSemanticKey) -> bool {
        match self {
            Self::Realm(realm_id) => key.realm_id == realm_id,
            Self::EnvironmentShape(shape_id) => key.environment_shape_id == Some(shape_id),
            Self::GlobalShape(shape_id) => key.global_shape_id == Some(shape_id),
            Self::Loader(loader_id) => key.loader_id == Some(loader_id),
            Self::LoaderConditions(conditions_hash) => {
                key.loader_conditions_hash == Some(conditions_hash)
            }
            Self::MetadataLayoutVersionMismatch(expected) => {
                key.metadata_layout_version != expected
            }
            Self::IrCompatibilityVersionMismatch(expected) => {
                key.ir_compatibility_version != expected
            }
            Self::OptimizationTier(tier) => key.optimization_tier == tier,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum JitToolingPinKind {
    Debugger,
    Profiler,
    CrashReporter,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct JitCodeCacheConfig {
    pub max_active_bytes: usize,
}

impl JitCodeCacheConfig {
    pub const fn new(max_active_bytes: usize) -> Self {
        Self { max_active_bytes }
    }

    pub const fn unbounded() -> Self {
        Self {
            max_active_bytes: usize::MAX,
        }
    }
}

impl Default for JitCodeCacheConfig {
    fn default() -> Self {
        Self::unbounded()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct JitCodeCacheStats {
    pub active_entries: usize,
    pub active_code_bytes: usize,
    pub retired_images: usize,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct JitToolingLookup {
    pub image_id: u64,
    pub code_range: AotCodeRangeRecord,
    pub safepoint: Option<SafepointRecord>,
    pub symbolized_frame: Option<SymbolizedFrame>,
}

#[derive(Debug)]
struct JitRetainedImage {
    key: JitSemanticKey,
    symbol: JitFragmentSymbol,
    published: Arc<OwnedPublishedAotImage>,
    tooling_pin_count: AtomicUsize,
}

impl JitRetainedImage {
    fn lookup_pc(&self, pc: usize) -> Option<JitToolingLookup> {
        let code_range = self.published.find_range(pc).copied()?;
        let safepoint = self.published.find_safepoint(&code_range, pc).cloned();
        Some(JitToolingLookup {
            image_id: self.symbol.image_id,
            code_range,
            safepoint,
            symbolized_frame: self.published.symbolize_pc(pc),
        })
    }
}

struct CachedJitFragment {
    retained: Arc<JitRetainedImage>,
    installed: InstalledJitFragment,
    code_size: usize,
    registry: AotImageRegistry,
    active_frame_count: AtomicUsize,
}

#[derive(Clone)]
pub struct JitCodeHandle {
    inner: Arc<CachedJitFragment>,
}

impl JitCodeHandle {
    fn new(
        key: JitSemanticKey,
        installed: InstalledJitFragment,
        registry: AotImageRegistry,
    ) -> Result<Self, BackendPlanError> {
        let symbol = build_fragment_symbol(&installed)?;
        let code_size = installed.text_section().len();
        let retained = Arc::new(JitRetainedImage {
            key,
            symbol,
            published: Arc::clone(installed.published()),
            tooling_pin_count: AtomicUsize::new(0),
        });
        Ok(Self {
            inner: Arc::new(CachedJitFragment {
                retained,
                installed,
                code_size,
                registry,
                active_frame_count: AtomicUsize::new(0),
            }),
        })
    }

    pub fn key(&self) -> &JitSemanticKey {
        &self.inner.retained.key
    }

    pub fn symbol(&self) -> &JitFragmentSymbol {
        &self.inner.retained.symbol
    }

    pub fn installed(&self) -> &InstalledJitFragment {
        &self.inner.installed
    }

    pub fn fragment_id(&self) -> u32 {
        self.inner.retained.symbol.fragment_id
    }

    pub fn image_id(&self) -> u64 {
        self.inner.retained.symbol.image_id
    }

    pub fn function_id(&self) -> u32 {
        self.inner.retained.symbol.function_id
    }

    pub fn debug_record_id(&self) -> u32 {
        self.inner.retained.symbol.debug_record_id
    }

    pub fn entry_address(&self) -> usize {
        self.inner.retained.symbol.entry_address
    }

    pub fn code_size(&self) -> usize {
        self.inner.code_size
    }

    pub fn active_frame_count(&self) -> usize {
        self.inner.active_frame_count.load(Ordering::Acquire)
    }

    pub fn tooling_pin_count(&self) -> usize {
        self.inner
            .retained
            .tooling_pin_count
            .load(Ordering::Acquire)
    }

    pub fn pin_for_tooling(&self, kind: JitToolingPinKind) -> JitToolingPinRecord {
        JitToolingPinRecord::new(kind, Arc::clone(&self.inner.retained))
    }

    pub(crate) fn enter_frame(&self) -> JitActiveFrame {
        self.inner.active_frame_count.fetch_add(1, Ordering::AcqRel);
        JitActiveFrame {
            handle: self.clone(),
        }
    }
}

impl fmt::Debug for JitCodeHandle {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("JitCodeHandle")
            .field("fragment_id", &self.fragment_id())
            .field("image_id", &self.image_id())
            .field("function_id", &self.function_id())
            .field(
                "entry_address",
                &format_args!("{:#x}", self.entry_address()),
            )
            .field("code_size", &self.code_size())
            .field("tooling_pin_count", &self.tooling_pin_count())
            .finish()
    }
}

impl Drop for CachedJitFragment {
    fn drop(&mut self) {
        let active_frames = self.active_frame_count.load(Ordering::Acquire);
        assert_eq!(
            active_frames, 0,
            "JIT fragment {} dropped while {} active frames remain",
            self.retained.symbol.fragment_id, active_frames
        );
        self.registry
            .retire(self.retained.symbol.image_id)
            .expect("last JIT handle drop must retire an active published image");
    }
}

pub struct JitToolingPinRecord {
    kind: JitToolingPinKind,
    retained: Arc<JitRetainedImage>,
}

impl JitToolingPinRecord {
    fn new(kind: JitToolingPinKind, retained: Arc<JitRetainedImage>) -> Self {
        retained.tooling_pin_count.fetch_add(1, Ordering::AcqRel);
        Self { kind, retained }
    }

    pub fn kind(&self) -> JitToolingPinKind {
        self.kind
    }

    pub fn key(&self) -> &JitSemanticKey {
        &self.retained.key
    }

    pub fn symbol(&self) -> &JitFragmentSymbol {
        &self.retained.symbol
    }

    pub fn image_id(&self) -> u64 {
        self.retained.symbol.image_id
    }

    pub fn fragment_id(&self) -> u32 {
        self.retained.symbol.fragment_id
    }

    pub fn function_id(&self) -> u32 {
        self.retained.symbol.function_id
    }

    pub fn debug_record_id(&self) -> u32 {
        self.retained.symbol.debug_record_id
    }

    pub fn entry_address(&self) -> usize {
        self.retained.symbol.entry_address
    }

    pub fn unwind_record_id(&self) -> u32 {
        self.retained.symbol.unwind_record_id
    }

    pub fn published_image(&self) -> &Arc<OwnedPublishedAotImage> {
        &self.retained.published
    }

    pub fn contains_pc(&self, pc: usize) -> bool {
        self.retained.published.contains_pc(pc)
    }

    pub fn lookup_pc(&self, pc: usize) -> Option<JitToolingLookup> {
        self.retained.lookup_pc(pc)
    }
}

impl Clone for JitToolingPinRecord {
    fn clone(&self) -> Self {
        Self::new(self.kind, Arc::clone(&self.retained))
    }
}

impl fmt::Debug for JitToolingPinRecord {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("JitToolingPinRecord")
            .field("kind", &self.kind)
            .field("fragment_id", &self.fragment_id())
            .field("image_id", &self.image_id())
            .field("function_id", &self.function_id())
            .field(
                "entry_address",
                &format_args!("{:#x}", self.entry_address()),
            )
            .finish()
    }
}

impl Drop for JitToolingPinRecord {
    fn drop(&mut self) {
        let previous = self
            .retained
            .tooling_pin_count
            .fetch_sub(1, Ordering::AcqRel);
        assert!(
            previous > 0,
            "JIT fragment {} tooling pin count underflowed",
            self.fragment_id()
        );
    }
}

pub(crate) struct JitActiveFrame {
    handle: JitCodeHandle,
}

impl fmt::Debug for JitActiveFrame {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("JitActiveFrame")
            .field("fragment_id", &self.handle.fragment_id())
            .field("function_id", &self.handle.function_id())
            .finish()
    }
}

impl Drop for JitActiveFrame {
    fn drop(&mut self) {
        let previous = self
            .handle
            .inner
            .active_frame_count
            .fetch_sub(1, Ordering::AcqRel);
        assert!(
            previous > 0,
            "JIT fragment {} active-frame count underflowed",
            self.handle.fragment_id()
        );
    }
}

#[derive(Clone, Debug)]
struct ActiveCacheEntry {
    handle: JitCodeHandle,
    last_access_tick: u64,
}

#[derive(Debug, Default)]
struct JitCodeCacheState {
    active_by_key: BTreeMap<JitSemanticKey, ActiveCacheEntry>,
    key_by_fragment_id: BTreeMap<u32, JitSemanticKey>,
    active_code_bytes: usize,
    access_tick: u64,
}

impl JitCodeCacheState {
    fn next_access_tick(&mut self) -> u64 {
        self.access_tick = self.access_tick.saturating_add(1);
        self.access_tick
    }
}

#[derive(Debug)]
pub struct JitCodeCache {
    config: JitCodeCacheConfig,
    registry: AotImageRegistry,
    state: Mutex<JitCodeCacheState>,
}

impl JitCodeCache {
    pub fn new(config: JitCodeCacheConfig) -> Self {
        Self::with_registry(config, AotImageRegistry::new())
    }

    pub fn with_registry(config: JitCodeCacheConfig, registry: AotImageRegistry) -> Self {
        Self {
            config,
            registry,
            state: Mutex::new(JitCodeCacheState::default()),
        }
    }

    pub fn install_fragment(
        &self,
        key: JitSemanticKey,
        image_id: u64,
        fragment_id: u32,
        text_section: MachineCodeSection,
        function: AotImageFunction<'_>,
    ) -> Result<JitCodeHandle, BackendPlanError> {
        self.install_fragment_inner(
            key,
            image_id,
            fragment_id,
            text_section,
            function,
            None,
            &[],
            &[],
        )
    }

    pub fn install_fragment_with_mir_debug(
        &self,
        key: JitSemanticKey,
        image_id: u64,
        fragment_id: u32,
        text_section: MachineCodeSection,
        function: AotImageFunction<'_>,
        mir_debug_records: &[MirDebugRecordDerivation<'_>],
        extra_known_records: &[CodeDebugRecord],
    ) -> Result<JitCodeHandle, BackendPlanError> {
        self.install_fragment_inner(
            key,
            image_id,
            fragment_id,
            text_section,
            function,
            None,
            mir_debug_records,
            extra_known_records,
        )
    }

    pub fn install_linked_fragment(
        &self,
        key: JitSemanticKey,
        image_id: u64,
        fragment_id: u32,
        text_section: MachineCodeSection,
        function: AotImageFunction<'_>,
        resolver: &dyn CodeLinkResolver,
    ) -> Result<JitCodeHandle, BackendPlanError> {
        self.install_fragment_inner(
            key,
            image_id,
            fragment_id,
            text_section,
            function,
            Some(resolver),
            &[],
            &[],
        )
    }

    pub fn install_linked_fragment_with_mir_debug(
        &self,
        key: JitSemanticKey,
        image_id: u64,
        fragment_id: u32,
        text_section: MachineCodeSection,
        function: AotImageFunction<'_>,
        mir_debug_records: &[MirDebugRecordDerivation<'_>],
        extra_known_records: &[CodeDebugRecord],
        resolver: &dyn CodeLinkResolver,
    ) -> Result<JitCodeHandle, BackendPlanError> {
        self.install_fragment_inner(
            key,
            image_id,
            fragment_id,
            text_section,
            function,
            Some(resolver),
            mir_debug_records,
            extra_known_records,
        )
    }

    fn install_fragment_inner(
        &self,
        key: JitSemanticKey,
        image_id: u64,
        fragment_id: u32,
        text_section: MachineCodeSection,
        function: AotImageFunction<'_>,
        resolver: Option<&dyn CodeLinkResolver>,
        mir_debug_records: &[MirDebugRecordDerivation<'_>],
        extra_known_records: &[CodeDebugRecord],
    ) -> Result<JitCodeHandle, BackendPlanError> {
        let mut state = self.lock_state();
        validate_jit_key_compatibility(&key)?;
        if state.active_by_key.contains_key(&key) {
            return Err(code_cache_error(format!(
                "JIT cache already contains semantic key for realm {} source {} tier {:?}",
                key.realm_id, key.source_hash, key.optimization_tier
            )));
        }
        if state.key_by_fragment_id.contains_key(&fragment_id) {
            return Err(code_cache_error(format!(
                "JIT cache already contains fragment {}",
                fragment_id
            )));
        }

        let installed = match resolver {
            Some(resolver) => install_linked_jit_fragment_with_mir_debug(
                image_id,
                fragment_id,
                text_section,
                function,
                mir_debug_records,
                extra_known_records,
                &self.registry,
                resolver,
            )?,
            None => install_jit_fragment_with_mir_debug(
                image_id,
                fragment_id,
                text_section,
                function,
                mir_debug_records,
                extra_known_records,
                &self.registry,
            )?,
        };
        let handle = JitCodeHandle::new(key, installed, self.registry.clone())?;

        state.active_code_bytes = state
            .active_code_bytes
            .checked_add(handle.code_size())
            .ok_or_else(|| code_cache_error("active JIT code size overflow"))?;
        let last_access_tick = state.next_access_tick();
        state.key_by_fragment_id.insert(fragment_id, key);
        state.active_by_key.insert(
            key,
            ActiveCacheEntry {
                handle: handle.clone(),
                last_access_tick,
            },
        );
        self.enforce_budget_locked(&mut state, Some(fragment_id))?;
        Ok(handle)
    }

    pub fn lookup(&self, key: &JitSemanticKey) -> Option<JitCodeHandle> {
        let mut state = self.lock_state();
        let last_access_tick = state.next_access_tick();
        let entry = state.active_by_key.get_mut(key)?;
        entry.last_access_tick = last_access_tick;
        Some(entry.handle.clone())
    }

    pub fn resolve_fragment(&self, fragment_id: u32) -> Option<JitFragmentSymbol> {
        let mut state = self.lock_state();
        let key = state.key_by_fragment_id.get(&fragment_id).copied()?;
        let last_access_tick = state.next_access_tick();
        let entry = state.active_by_key.get_mut(&key)?;
        entry.last_access_tick = last_access_tick;
        Some(entry.handle.symbol().clone())
    }

    pub fn invalidate(
        &self,
        invalidation: JitCacheInvalidation,
    ) -> Result<usize, BackendPlanError> {
        let mut state = self.lock_state();
        let keys = state
            .active_by_key
            .keys()
            .copied()
            .filter(|key| invalidation.matches(key))
            .collect::<Vec<_>>();

        for key in &keys {
            self.retire_active_entry_locked(&mut state, key)?;
        }
        Ok(keys.len())
    }

    pub fn active_entry_count(&self) -> usize {
        self.lock_state().active_by_key.len()
    }

    pub fn active_code_bytes(&self) -> usize {
        self.lock_state().active_code_bytes
    }

    pub fn active_image_count(&self) -> usize {
        self.registry.active_count()
    }

    pub fn retired_image_count(&self) -> usize {
        self.registry.retired_count()
    }

    pub fn sweep_retired_images(&self) -> usize {
        self.registry.sweep_retired()
    }

    pub fn lookup_pc(&self, pc: usize) -> LookupResult {
        self.registry.lookup(pc)
    }

    pub fn stats(&self) -> JitCodeCacheStats {
        let state = self.lock_state();
        JitCodeCacheStats {
            active_entries: state.active_by_key.len(),
            active_code_bytes: state.active_code_bytes,
            retired_images: self.registry.retired_count(),
        }
    }

    fn enforce_budget_locked(
        &self,
        state: &mut JitCodeCacheState,
        protected_fragment_id: Option<u32>,
    ) -> Result<(), BackendPlanError> {
        if self.config.max_active_bytes == usize::MAX {
            return Ok(());
        }

        while state.active_code_bytes > self.config.max_active_bytes {
            let candidate_key = state
                .active_by_key
                .iter()
                .filter(|(_, entry)| Some(entry.handle.fragment_id()) != protected_fragment_id)
                .min_by_key(|(_, entry)| entry.last_access_tick)
                .map(|(key, _)| *key);
            let Some(candidate_key) = candidate_key else {
                break;
            };
            self.retire_active_entry_locked(state, &candidate_key)?;
        }
        Ok(())
    }

    fn retire_active_entry_locked(
        &self,
        state: &mut JitCodeCacheState,
        key: &JitSemanticKey,
    ) -> Result<JitCodeHandle, BackendPlanError> {
        let entry = state.active_by_key.remove(key).ok_or_else(|| {
            code_cache_error(format!(
                "JIT cache is missing active entry for realm {} source {}",
                key.realm_id, key.source_hash
            ))
        })?;
        state.key_by_fragment_id.remove(&entry.handle.fragment_id());
        state.active_code_bytes = state
            .active_code_bytes
            .checked_sub(entry.handle.code_size())
            .ok_or_else(|| code_cache_error("active JIT code size underflow"))?;
        Ok(entry.handle)
    }

    fn lock_state(&self) -> MutexGuard<'_, JitCodeCacheState> {
        match self.state.lock() {
            Ok(guard) => guard,
            Err(poisoned) => poisoned.into_inner(),
        }
    }
}

impl CodeLinkResolver for JitCodeCache {
    fn resolve_jit_fragment_entry(&self, fragment_id: u32) -> Option<usize> {
        self.resolve_fragment(fragment_id)
            .map(|symbol| symbol.entry_address)
    }
}

fn build_fragment_symbol(
    fragment: &InstalledJitFragment,
) -> Result<JitFragmentSymbol, BackendPlanError> {
    let function = fragment.function();
    let range = find_code_range(
        fragment.published().image().code_ranges.as_slice(),
        function.function_id,
    )
    .ok_or_else(|| {
        code_cache_error(format!(
            "installed JIT fragment {} is missing published range metadata for function {}",
            fragment.fragment_id(),
            function.function_id
        ))
    })?;
    Ok(JitFragmentSymbol {
        image_id: fragment.published().image_id(),
        fragment_id: fragment.fragment_id(),
        function_id: function.function_id,
        begin_offset: function.begin_offset,
        end_offset: function.end_offset,
        entry_address: function.entry_address,
        debug_record_id: fragment
            .published()
            .find_debug_record(function.function_id)
            .map(|record| record.debug_record_id)
            .ok_or_else(|| {
                code_cache_error(format!(
                    "installed JIT fragment {} is missing published debug metadata for function {}",
                    fragment.fragment_id(),
                    function.function_id
                ))
            })?,
        unwind_record_id: range.unwind_record_id,
    })
}

fn find_code_range(ranges: &[AotCodeRangeRecord], function_id: u32) -> Option<&AotCodeRangeRecord> {
    ranges.iter().find(|range| range.function_id == function_id)
}

fn code_cache_error(message: impl Into<String>) -> BackendPlanError {
    BackendPlanError::CodeCache(message.into())
}

fn validate_jit_key_compatibility(key: &JitSemanticKey) -> Result<(), BackendPlanError> {
    if key.metadata_layout_version != CURRENT_METADATA_LAYOUT_VERSION {
        return Err(code_cache_error(format!(
            "JIT fragment metadata layout version {} does not match the runtime's {}",
            key.metadata_layout_version, CURRENT_METADATA_LAYOUT_VERSION
        )));
    }
    if key.ir_compatibility_version != CURRENT_IR_COMPATIBILITY_VERSION {
        return Err(code_cache_error(format!(
            "JIT fragment IR compatibility version {} does not match the runtime's {}",
            key.ir_compatibility_version, CURRENT_IR_COMPATIBILITY_VERSION
        )));
    }
    Ok(())
}
