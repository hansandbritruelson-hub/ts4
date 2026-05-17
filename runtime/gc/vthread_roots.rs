use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, Weak};

use super::tracing_descriptor::{GcResult, Value, is_heap_reference};

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum VThreadRootKind {
    PendingTask,
    RunningTask,
    TaskHandle,
    IntervalHandle,
    Microtask,
    Timer,
    PromiseContinuation,
    AsyncHandle,
    MailboxMessage,
    KeptObjects,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct VThreadRootStats {
    pub pending_task_records: usize,
    pub running_task_records: usize,
    pub task_handle_records: usize,
    pub interval_handle_records: usize,
    pub microtask_records: usize,
    pub timer_records: usize,
    pub promise_continuation_records: usize,
    pub async_handle_records: usize,
    pub mailbox_message_records: usize,
    pub kept_object_records: usize,
    pub total_slots: usize,
    pub heap_slots: usize,
}

impl VThreadRootStats {
    fn record(&mut self, kind: VThreadRootKind, roots: &[Value]) {
        match kind {
            VThreadRootKind::PendingTask => self.pending_task_records += 1,
            VThreadRootKind::RunningTask => self.running_task_records += 1,
            VThreadRootKind::TaskHandle => self.task_handle_records += 1,
            VThreadRootKind::IntervalHandle => self.interval_handle_records += 1,
            VThreadRootKind::Microtask => self.microtask_records += 1,
            VThreadRootKind::Timer => self.timer_records += 1,
            VThreadRootKind::PromiseContinuation => self.promise_continuation_records += 1,
            VThreadRootKind::AsyncHandle => self.async_handle_records += 1,
            VThreadRootKind::MailboxMessage => self.mailbox_message_records += 1,
            VThreadRootKind::KeptObjects => self.kept_object_records += 1,
        }
        self.total_slots += roots.len();
        self.heap_slots += roots
            .iter()
            .copied()
            .filter(|value| is_heap_reference(*value))
            .count();
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PublishedVThreadRootRecordSnapshot {
    pub record_id: u64,
    pub kind: VThreadRootKind,
    pub roots: Vec<Value>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VThreadRootSnapshot {
    pub vthread_id: usize,
    pub published_epoch: usize,
    pub records: Vec<PublishedVThreadRootRecordSnapshot>,
    pub stats: VThreadRootStats,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct VThreadRootSlot {
    pub record_id: u64,
    pub kind: VThreadRootKind,
    pub slot_index: usize,
    pub value: Value,
}

#[derive(Clone)]
pub struct VThreadRootRegistry {
    inner: Arc<VThreadRootRegistryInner>,
}

impl VThreadRootRegistry {
    pub fn new(vthread_id: usize) -> Self {
        Self {
            inner: Arc::new(VThreadRootRegistryInner {
                vthread_id,
                next_record_id: AtomicU64::new(1),
                published_epoch: AtomicUsize::new(0),
                state: Mutex::new(VThreadRootRegistryState::default()),
            }),
        }
    }

    pub fn vthread_id(&self) -> usize {
        self.inner.vthread_id
    }

    pub fn published_epoch(&self) -> usize {
        self.inner.published_epoch.load(Ordering::Acquire)
    }

    pub fn publish_record<I>(&self, kind: VThreadRootKind, roots: I) -> PublishedVThreadRootRecord
    where
        I: IntoIterator<Item = Value>,
    {
        let record_id = self.inner.next_record_id.fetch_add(1, Ordering::Relaxed);
        {
            let mut state = self
                .inner
                .state
                .lock()
                .expect("vthread root registry mutex poisoned");
            state.records.insert(
                record_id,
                VThreadRootRecordState {
                    kind,
                    roots: roots.into_iter().collect(),
                },
            );
        }
        self.inner.bump_epoch();
        PublishedVThreadRootRecord {
            inner: Arc::new(PublishedVThreadRootRecordInner {
                registry: Arc::downgrade(&self.inner),
                record_id,
                retired: AtomicBool::new(false),
            }),
        }
    }

    pub fn snapshot(&self) -> VThreadRootSnapshot {
        let records = {
            let state = self
                .inner
                .state
                .lock()
                .expect("vthread root registry mutex poisoned");
            state
                .records
                .iter()
                .filter(|(_, record)| !record.roots.is_empty())
                .map(|(record_id, record)| PublishedVThreadRootRecordSnapshot {
                    record_id: *record_id,
                    kind: record.kind,
                    roots: record.roots.clone(),
                })
                .collect::<Vec<_>>()
        };
        let mut stats = VThreadRootStats::default();
        for record in &records {
            stats.record(record.kind, &record.roots);
        }
        VThreadRootSnapshot {
            vthread_id: self.inner.vthread_id,
            published_epoch: self.inner.published_epoch.load(Ordering::Acquire),
            records,
            stats,
        }
    }

    pub fn scan_heap_roots<F>(&self, mut visitor: F) -> GcResult<VThreadRootStats>
    where
        F: FnMut(VThreadRootSlot) -> GcResult<()>,
    {
        let snapshot = self.snapshot();
        for record in &snapshot.records {
            for (slot_index, value) in record.roots.iter().copied().enumerate() {
                if !is_heap_reference(value) {
                    continue;
                }
                visitor(VThreadRootSlot {
                    record_id: record.record_id,
                    kind: record.kind,
                    slot_index,
                    value,
                })?;
            }
        }
        Ok(snapshot.stats)
    }
}

#[derive(Clone)]
pub struct PublishedVThreadRootRecord {
    inner: Arc<PublishedVThreadRootRecordInner>,
}

impl PublishedVThreadRootRecord {
    pub fn id(&self) -> u64 {
        self.inner.record_id
    }

    pub fn transition(&self, kind: VThreadRootKind) -> GcResult<()> {
        self.inner.transition(Some(kind), None)
    }

    pub fn replace_roots<I>(&self, roots: I) -> GcResult<()>
    where
        I: IntoIterator<Item = Value>,
    {
        self.inner
            .transition(None, Some(roots.into_iter().collect()))
    }

    pub fn transition_with_roots<I>(&self, kind: VThreadRootKind, roots: I) -> GcResult<()>
    where
        I: IntoIterator<Item = Value>,
    {
        self.inner
            .transition(Some(kind), Some(roots.into_iter().collect()))
    }

    pub fn retire(&self) -> GcResult<()> {
        self.inner.retire()
    }
}

struct VThreadRootRegistryInner {
    vthread_id: usize,
    next_record_id: AtomicU64,
    published_epoch: AtomicUsize,
    state: Mutex<VThreadRootRegistryState>,
}

impl VThreadRootRegistryInner {
    fn update_record(
        &self,
        record_id: u64,
        kind: Option<VThreadRootKind>,
        roots: Option<Vec<Value>>,
    ) -> GcResult<()> {
        let mut state = self
            .state
            .lock()
            .expect("vthread root registry mutex poisoned");
        let record = state
            .records
            .get_mut(&record_id)
            .ok_or_else(|| format!("vthread root record {record_id} is not published"))?;
        if let Some(kind) = kind {
            record.kind = kind;
        }
        if let Some(roots) = roots {
            record.roots = roots;
        }
        drop(state);
        self.bump_epoch();
        Ok(())
    }

    fn retire_record(&self, record_id: u64) {
        let removed = {
            let mut state = self
                .state
                .lock()
                .expect("vthread root registry mutex poisoned");
            state.records.remove(&record_id).is_some()
        };
        if removed {
            self.bump_epoch();
        }
    }

    fn bump_epoch(&self) {
        self.published_epoch.fetch_add(1, Ordering::Release);
    }
}

#[derive(Default)]
struct VThreadRootRegistryState {
    records: BTreeMap<u64, VThreadRootRecordState>,
}

struct VThreadRootRecordState {
    kind: VThreadRootKind,
    roots: Vec<Value>,
}

struct PublishedVThreadRootRecordInner {
    registry: Weak<VThreadRootRegistryInner>,
    record_id: u64,
    retired: AtomicBool,
}

impl PublishedVThreadRootRecordInner {
    fn transition(&self, kind: Option<VThreadRootKind>, roots: Option<Vec<Value>>) -> GcResult<()> {
        if self.retired.load(Ordering::Acquire) {
            return Err(format!(
                "vthread root record {} is already retired",
                self.record_id
            ));
        }
        let Some(registry) = self.registry.upgrade() else {
            self.retired.store(true, Ordering::Release);
            return Ok(());
        };
        registry.update_record(self.record_id, kind, roots)
    }

    fn retire(&self) -> GcResult<()> {
        if self.retired.swap(true, Ordering::AcqRel) {
            return Ok(());
        }
        if let Some(registry) = self.registry.upgrade() {
            registry.retire_record(self.record_id);
        }
        Ok(())
    }
}

impl Drop for PublishedVThreadRootRecordInner {
    fn drop(&mut self) {
        let _ = self.retire();
    }
}

#[cfg(test)]
mod tests {
    use super::{VThreadRootKind, VThreadRootRegistry};

    #[test]
    fn registry_snapshots_track_kinds_and_heap_reference_slots() -> Result<(), String> {
        let registry = VThreadRootRegistry::new(17);
        let pending =
            registry.publish_record(VThreadRootKind::PendingTask, [0x1000, 0x1003, 0x2000]);
        let timer = registry.publish_record(VThreadRootKind::Timer, [0x3000, 0xA]);
        let interval = registry.publish_record(VThreadRootKind::IntervalHandle, [0x4000, 0x4008]);

        let snapshot = registry.snapshot();
        assert_eq!(snapshot.vthread_id, 17);
        assert_eq!(snapshot.records.len(), 3);
        assert_eq!(snapshot.stats.pending_task_records, 1);
        assert_eq!(snapshot.stats.timer_records, 1);
        assert_eq!(snapshot.stats.interval_handle_records, 1);
        assert_eq!(snapshot.stats.total_slots, 7);
        assert_eq!(snapshot.stats.heap_slots, 5);

        let mut visited = Vec::new();
        let stats = registry.scan_heap_roots(|slot| {
            visited.push((slot.kind, slot.slot_index, slot.value));
            Ok(())
        })?;
        assert_eq!(stats.heap_slots, 5);
        assert_eq!(
            visited,
            vec![
                (VThreadRootKind::PendingTask, 0, 0x1000),
                (VThreadRootKind::PendingTask, 2, 0x2000),
                (VThreadRootKind::Timer, 0, 0x3000),
                (VThreadRootKind::IntervalHandle, 0, 0x4000),
                (VThreadRootKind::IntervalHandle, 1, 0x4008),
            ]
        );

        pending.retire()?;
        timer.retire()?;
        interval.retire()?;
        assert!(registry.snapshot().records.is_empty());
        Ok(())
    }

    #[test]
    fn published_records_can_transition_between_task_lifecycle_states() -> Result<(), String> {
        let registry = VThreadRootRegistry::new(3);
        let record = registry.publish_record(VThreadRootKind::PendingTask, [0x1000]);
        assert_eq!(record.id(), 1);

        record.transition(VThreadRootKind::RunningTask)?;
        record.transition_with_roots(VThreadRootKind::TaskHandle, [0x2000, 0x2008])?;

        let snapshot = registry.snapshot();
        assert_eq!(snapshot.stats.task_handle_records, 1);
        assert_eq!(snapshot.stats.heap_slots, 2);
        assert_eq!(snapshot.records[0].kind, VThreadRootKind::TaskHandle);
        assert_eq!(snapshot.records[0].roots, vec![0x2000, 0x2008]);

        record.retire()?;
        record.retire()?;
        assert!(registry.snapshot().records.is_empty());
        Ok(())
    }
}
