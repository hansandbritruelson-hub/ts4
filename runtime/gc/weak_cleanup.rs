use std::collections::{BTreeMap, VecDeque};
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use super::tracing_descriptor::{
    FinalizationQueueEntry, GcResult, HeapObject, Value, encode_heap_object, is_heap_reference,
};
use crate::runtime::vthread::{VThread, VThreadError, VThreadGcTaskRoots};

pub type FinalizationCallback = dyn Fn(&[FinalizationQueueEntry]) + Send + Sync + 'static;

#[derive(Clone)]
pub enum WeakCleanupHomeDomain {
    MainThread(MainThreadCleanupQueue),
    VThread(VThread),
}

impl WeakCleanupHomeDomain {
    fn label(&self) -> &'static str {
        match self {
            Self::MainThread(_) => "main-thread",
            Self::VThread(_) => "vthread",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct WeakCleanupPublishReport {
    pub published_jobs: usize,
    pub published_entries: usize,
    pub dropped_jobs: usize,
    pub dropped_entries: usize,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct WeakCleanupSchedulerTelemetry {
    pub registered_registries: usize,
    pub published_jobs: usize,
    pub published_entries: usize,
    pub dropped_jobs: usize,
    pub dropped_entries: usize,
    pub main_thread_jobs: usize,
    pub vthread_jobs: usize,
}

#[derive(Clone)]
pub struct WeakCleanupScheduler {
    inner: Arc<WeakCleanupSchedulerInner>,
}

impl WeakCleanupScheduler {
    pub fn new() -> Self {
        Self {
            inner: Arc::new(WeakCleanupSchedulerInner::default()),
        }
    }

    pub fn register_registry(
        &self,
        registry: *const HeapObject,
        home_domain: WeakCleanupHomeDomain,
        callback: Arc<FinalizationCallback>,
    ) -> GcResult<()> {
        let registry_key = registry_key(registry)?;
        let mut registries = self
            .inner
            .registries
            .lock()
            .expect("weak cleanup registry mutex poisoned");
        if registries.contains_key(&registry_key) {
            return Err(format!(
                "weak cleanup registry {registry_key:#x} is already registered"
            ));
        }
        registries.insert(
            registry_key,
            RegisteredFinalizationRegistry {
                registry,
                home_domain,
                callback,
            },
        );
        drop(registries);
        self.inner.refresh_registered_registry_count();
        Ok(())
    }

    pub fn unregister_registry(&self, registry: *const HeapObject) -> bool {
        let Ok(registry_key) = registry_key(registry) else {
            return false;
        };
        let removed = self
            .inner
            .registries
            .lock()
            .expect("weak cleanup registry mutex poisoned")
            .remove(&registry_key)
            .is_some();
        if removed {
            self.inner.refresh_registered_registry_count();
        }
        removed
    }

    pub fn telemetry(&self) -> WeakCleanupSchedulerTelemetry {
        *self
            .inner
            .telemetry
            .lock()
            .expect("weak cleanup telemetry mutex poisoned")
    }

    pub fn publish<I>(&self, entries: I) -> GcResult<WeakCleanupPublishReport>
    where
        I: IntoIterator<Item = FinalizationQueueEntry>,
    {
        let mut registry_order = Vec::new();
        let mut registry_entries = BTreeMap::<usize, Vec<FinalizationQueueEntry>>::new();
        for entry in entries {
            let registry_key = registry_key(entry.registry)?;
            if !registry_entries.contains_key(&registry_key) {
                registry_order.push(registry_key);
            }
            registry_entries
                .entry(registry_key)
                .or_default()
                .push(entry);
        }

        if registry_order.is_empty() {
            return Ok(WeakCleanupPublishReport::default());
        }

        let registries = {
            let state = self
                .inner
                .registries
                .lock()
                .expect("weak cleanup registry mutex poisoned");
            registry_order
                .iter()
                .map(|registry_key| {
                    state.get(registry_key).cloned().ok_or_else(|| {
                        format!("weak cleanup registry {registry_key:#x} is not registered")
                    })
                })
                .collect::<GcResult<Vec<_>>>()?
        };

        let mut report = WeakCleanupPublishReport::default();
        for registry in registries {
            let registry_key = registry_key(registry.registry)?;
            let mut registry_batch = registry_entries
                .remove(&registry_key)
                .expect("registered weak cleanup batch should exist");
            registry_batch.sort_by_key(|entry| (entry.registration_id, entry.pair_index));
            let roots = cleanup_roots(registry.registry, &registry_batch)?;
            let root_count = registry_batch.len();
            let published = match &registry.home_domain {
                WeakCleanupHomeDomain::MainThread(queue) => queue.publish_job(
                    registry.registry,
                    registry_batch,
                    roots,
                    registry.callback.clone(),
                ),
                WeakCleanupHomeDomain::VThread(vthread) => {
                    match vthread.run_with_gc_roots(VThreadGcTaskRoots::new(roots), {
                        let callback = registry.callback.clone();
                        let batch = registry_batch;
                        move || {
                            callback(&batch);
                            Ok::<_, VThreadError>(())
                        }
                    }) {
                        Ok(_) => true,
                        Err(VThreadError::InvalidState { .. }) => false,
                        Err(error) => {
                            return Err(format!(
                                "failed to publish weak cleanup job to {} domain: {error}",
                                registry.home_domain.label()
                            ));
                        }
                    }
                }
            };

            if published {
                report.published_jobs += 1;
                report.published_entries += root_count;
                self.inner
                    .record_publication(&registry.home_domain, root_count);
            } else {
                report.dropped_jobs += 1;
                report.dropped_entries += root_count;
                self.inner.record_drop(root_count);
            }
        }

        Ok(report)
    }
}

impl Default for WeakCleanupScheduler {
    fn default() -> Self {
        Self::new()
    }
}

#[derive(Default)]
struct WeakCleanupSchedulerInner {
    registries: Mutex<BTreeMap<usize, RegisteredFinalizationRegistry>>,
    telemetry: Mutex<WeakCleanupSchedulerTelemetry>,
}

impl WeakCleanupSchedulerInner {
    fn refresh_registered_registry_count(&self) {
        let registry_count = self
            .registries
            .lock()
            .expect("weak cleanup registry mutex poisoned")
            .len();
        let mut telemetry = self
            .telemetry
            .lock()
            .expect("weak cleanup telemetry mutex poisoned");
        telemetry.registered_registries = registry_count;
    }

    fn record_publication(&self, home_domain: &WeakCleanupHomeDomain, entry_count: usize) {
        let mut telemetry = self
            .telemetry
            .lock()
            .expect("weak cleanup telemetry mutex poisoned");
        telemetry.published_jobs += 1;
        telemetry.published_entries += entry_count;
        match home_domain {
            WeakCleanupHomeDomain::MainThread(_) => telemetry.main_thread_jobs += 1,
            WeakCleanupHomeDomain::VThread(_) => telemetry.vthread_jobs += 1,
        }
    }

    fn record_drop(&self, entry_count: usize) {
        let mut telemetry = self
            .telemetry
            .lock()
            .expect("weak cleanup telemetry mutex poisoned");
        telemetry.dropped_jobs += 1;
        telemetry.dropped_entries += entry_count;
    }
}

#[derive(Clone)]
struct RegisteredFinalizationRegistry {
    registry: *const HeapObject,
    home_domain: WeakCleanupHomeDomain,
    callback: Arc<FinalizationCallback>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct MainThreadCleanupQueueTelemetry {
    pub published_jobs: usize,
    pub published_entries: usize,
    pub drained_jobs: usize,
    pub drained_entries: usize,
    pub dropped_jobs: usize,
    pub dropped_entries: usize,
    pub max_pending_jobs: usize,
    pub max_pending_entries: usize,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MainThreadCleanupQueueSnapshot {
    pub closed_reason: Option<String>,
    pub pending_jobs: usize,
    pub pending_entries: usize,
    pub published_epoch: usize,
    pub telemetry: MainThreadCleanupQueueTelemetry,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct MainThreadCleanupRootStats {
    pub pending_jobs: usize,
    pub total_slots: usize,
    pub heap_slots: usize,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MainThreadCleanupRootRecordSnapshot {
    pub job_id: u64,
    pub registry: *const HeapObject,
    pub roots: Vec<Value>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MainThreadCleanupRootSnapshot {
    pub published_epoch: usize,
    pub records: Vec<MainThreadCleanupRootRecordSnapshot>,
    pub stats: MainThreadCleanupRootStats,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MainThreadCleanupRootSlot {
    pub job_id: u64,
    pub registry: *const HeapObject,
    pub slot_index: usize,
    pub value: Value,
}

#[derive(Clone)]
pub struct MainThreadCleanupQueue {
    inner: Arc<MainThreadCleanupQueueInner>,
}

impl MainThreadCleanupQueue {
    pub fn new() -> Self {
        Self {
            inner: Arc::new(MainThreadCleanupQueueInner {
                next_job_id: AtomicU64::new(1),
                published_epoch: AtomicUsize::new(0),
                state: Mutex::new(MainThreadCleanupQueueState::default()),
            }),
        }
    }

    pub fn snapshot(&self) -> MainThreadCleanupQueueSnapshot {
        let state = self
            .inner
            .state
            .lock()
            .expect("main-thread weak cleanup queue mutex poisoned");
        MainThreadCleanupQueueSnapshot {
            closed_reason: state.closed_reason.clone(),
            pending_jobs: state.jobs.len(),
            pending_entries: state.jobs.iter().map(|job| job.entries.len()).sum(),
            published_epoch: self.inner.published_epoch.load(Ordering::Acquire),
            telemetry: state.telemetry,
        }
    }

    pub fn root_snapshot(&self) -> MainThreadCleanupRootSnapshot {
        let records = {
            let state = self
                .inner
                .state
                .lock()
                .expect("main-thread weak cleanup queue mutex poisoned");
            state
                .jobs
                .iter()
                .map(|job| MainThreadCleanupRootRecordSnapshot {
                    job_id: job.job_id,
                    registry: job.registry,
                    roots: job.roots.clone(),
                })
                .collect::<Vec<_>>()
        };

        let mut stats = MainThreadCleanupRootStats::default();
        stats.pending_jobs = records.len();
        for record in &records {
            stats.total_slots += record.roots.len();
            stats.heap_slots += record
                .roots
                .iter()
                .copied()
                .filter(|value| is_heap_reference(*value))
                .count();
        }
        MainThreadCleanupRootSnapshot {
            published_epoch: self.inner.published_epoch.load(Ordering::Acquire),
            records,
            stats,
        }
    }

    pub fn scan_heap_roots<F>(&self, mut visitor: F) -> GcResult<MainThreadCleanupRootStats>
    where
        F: FnMut(MainThreadCleanupRootSlot) -> GcResult<()>,
    {
        let snapshot = self.root_snapshot();
        for record in &snapshot.records {
            for (slot_index, value) in record.roots.iter().copied().enumerate() {
                if !is_heap_reference(value) {
                    continue;
                }
                visitor(MainThreadCleanupRootSlot {
                    job_id: record.job_id,
                    registry: record.registry,
                    slot_index,
                    value,
                })?;
            }
        }
        Ok(snapshot.stats)
    }

    pub fn drain_ready(&self) -> usize {
        let mut drained = 0;
        loop {
            let Some(job) = self.take_next_job() else {
                break;
            };
            (job.callback)(&job.entries);
            let mut state = self
                .inner
                .state
                .lock()
                .expect("main-thread weak cleanup queue mutex poisoned");
            state.telemetry.drained_jobs += 1;
            state.telemetry.drained_entries += job.entries.len();
            drained += 1;
        }
        drained
    }

    pub fn shutdown(&self, reason: impl Into<Option<String>>) {
        let mut state = self
            .inner
            .state
            .lock()
            .expect("main-thread weak cleanup queue mutex poisoned");
        if state.closed_reason.is_some() {
            return;
        }
        state.closed_reason = reason.into();
        let dropped_jobs = state.jobs.len();
        let dropped_entries = state
            .jobs
            .iter()
            .map(|job| job.entries.len())
            .sum::<usize>();
        state.jobs.clear();
        state.telemetry.dropped_jobs += dropped_jobs;
        state.telemetry.dropped_entries += dropped_entries;
        drop(state);
        self.inner.bump_epoch();
    }

    fn publish_job(
        &self,
        registry: *const HeapObject,
        entries: Vec<FinalizationQueueEntry>,
        roots: Vec<Value>,
        callback: Arc<FinalizationCallback>,
    ) -> bool {
        let mut state = self
            .inner
            .state
            .lock()
            .expect("main-thread weak cleanup queue mutex poisoned");
        if state.closed_reason.is_some() {
            state.telemetry.dropped_jobs += 1;
            state.telemetry.dropped_entries += entries.len();
            return false;
        }

        let job_id = self.inner.next_job_id.fetch_add(1, Ordering::Relaxed);
        state.jobs.push_back(MainThreadCleanupJob {
            job_id,
            registry,
            entries,
            roots,
            callback,
        });
        state.telemetry.published_jobs += 1;
        state.telemetry.published_entries += state
            .jobs
            .back()
            .expect("published main-thread weak cleanup job should exist")
            .entries
            .len();
        let pending_entries = state
            .jobs
            .iter()
            .map(|job| job.entries.len())
            .sum::<usize>();
        state.telemetry.max_pending_jobs = state.telemetry.max_pending_jobs.max(state.jobs.len());
        state.telemetry.max_pending_entries =
            state.telemetry.max_pending_entries.max(pending_entries);
        drop(state);
        self.inner.bump_epoch();
        true
    }

    fn take_next_job(&self) -> Option<MainThreadCleanupJob> {
        let job = self
            .inner
            .state
            .lock()
            .expect("main-thread weak cleanup queue mutex poisoned")
            .jobs
            .pop_front();
        if job.is_some() {
            self.inner.bump_epoch();
        }
        job
    }
}

impl Default for MainThreadCleanupQueue {
    fn default() -> Self {
        Self::new()
    }
}

struct MainThreadCleanupQueueInner {
    next_job_id: AtomicU64,
    published_epoch: AtomicUsize,
    state: Mutex<MainThreadCleanupQueueState>,
}

impl MainThreadCleanupQueueInner {
    fn bump_epoch(&self) {
        self.published_epoch.fetch_add(1, Ordering::Release);
    }
}

#[derive(Default)]
struct MainThreadCleanupQueueState {
    closed_reason: Option<String>,
    jobs: VecDeque<MainThreadCleanupJob>,
    telemetry: MainThreadCleanupQueueTelemetry,
}

struct MainThreadCleanupJob {
    job_id: u64,
    registry: *const HeapObject,
    entries: Vec<FinalizationQueueEntry>,
    roots: Vec<Value>,
    callback: Arc<FinalizationCallback>,
}

fn registry_key(registry: *const HeapObject) -> GcResult<usize> {
    if registry.is_null() {
        return Err("weak cleanup registry pointer must not be null".into());
    }
    Ok(registry as usize)
}

fn cleanup_roots(
    registry: *const HeapObject,
    entries: &[FinalizationQueueEntry],
) -> GcResult<Vec<Value>> {
    let mut roots = Vec::with_capacity(entries.len() + 1);
    roots.push(encode_heap_object(registry));
    roots.extend(entries.iter().map(|entry| entry.holdings));
    Ok(roots)
}
