use super::async_context::{
    AsyncContextDomain, AsyncContextRuntime, AsyncContextSnapshot, AsyncResourceHandle,
    AsyncResourceKind,
};
use super::gc::tracing_descriptor::Value as GcRootValue;
use super::gc::vthread_roots::{PublishedVThreadRootRecord, VThreadRootKind};
use super::vthread::{VThread, VThreadError, VThreadGcTaskRoots, VThreadResult};
use std::cmp::Ordering as CmpOrdering;
use std::collections::{BTreeMap, BinaryHeap};
use std::fmt;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, Weak};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HostTimerOperationKind {
    Timeout,
    Interval,
}

#[derive(Debug)]
pub enum HostTimerRuntimeInitError {
    Spawn(std::io::Error),
}

impl fmt::Display for HostTimerRuntimeInitError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Spawn(error) => write!(formatter, "failed to spawn host timer worker: {error}"),
        }
    }
}

impl std::error::Error for HostTimerRuntimeInitError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Spawn(error) => Some(error),
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum HostTimerSubmitError {
    ShuttingDown,
}

impl fmt::Display for HostTimerSubmitError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::ShuttingDown => formatter.write_str("host timer runtime is shutting down"),
        }
    }
}

impl std::error::Error for HostTimerSubmitError {}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HostTimerTaskState {
    Pending,
    Queued,
    Running,
    Fulfilled,
    Rejected,
    Cancelled,
}

impl HostTimerTaskState {
    fn is_terminal(self) -> bool {
        matches!(self, Self::Fulfilled | Self::Rejected | Self::Cancelled)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HostTimerTaskTelemetrySnapshot {
    pub state: HostTimerTaskState,
    pub delay: Duration,
    pub fire_count: usize,
    pub last_lateness: Option<Duration>,
    pub callback_async_id: Option<u64>,
    pub callback_trigger_async_id: Option<u64>,
    pub callback_home_domain: Option<AsyncContextDomain>,
    pub last_error: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HostTimerRuntimeTelemetrySnapshot {
    pub pending_timeouts: usize,
    pub pending_intervals: usize,
    pub submitted_timeouts: u64,
    pub submitted_intervals: u64,
    pub fired_timeouts: u64,
    pub fired_intervals: u64,
    pub cancelled_timeouts: u64,
    pub cancelled_intervals: u64,
    pub dispatch_failures: u64,
    pub max_pending_timers: usize,
    pub last_lateness: Option<Duration>,
    pub max_lateness: Option<Duration>,
}

#[derive(Default)]
struct HostTimerRuntimeTelemetryState {
    submitted_timeouts: u64,
    submitted_intervals: u64,
    fired_timeouts: u64,
    fired_intervals: u64,
    cancelled_timeouts: u64,
    cancelled_intervals: u64,
    dispatch_failures: u64,
    max_pending_timers: usize,
    last_lateness: Option<Duration>,
    max_lateness: Option<Duration>,
}

impl HostTimerRuntimeTelemetryState {
    fn record_submission(&mut self, kind: HostTimerOperationKind, pending_timers: usize) {
        match kind {
            HostTimerOperationKind::Timeout => self.submitted_timeouts += 1,
            HostTimerOperationKind::Interval => self.submitted_intervals += 1,
        }
        self.max_pending_timers = self.max_pending_timers.max(pending_timers);
    }

    fn record_fired(&mut self, kind: HostTimerOperationKind, lateness: Duration) {
        match kind {
            HostTimerOperationKind::Timeout => self.fired_timeouts += 1,
            HostTimerOperationKind::Interval => self.fired_intervals += 1,
        }
        self.last_lateness = Some(lateness);
        self.max_lateness = Some(
            self.max_lateness
                .map(|current| current.max(lateness))
                .unwrap_or(lateness),
        );
    }

    fn record_cancelled(&mut self, kind: HostTimerOperationKind) {
        match kind {
            HostTimerOperationKind::Timeout => self.cancelled_timeouts += 1,
            HostTimerOperationKind::Interval => self.cancelled_intervals += 1,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct ScheduledTimerKey {
    timer_id: u64,
    deadline: Instant,
    order: u64,
}

impl Ord for ScheduledTimerKey {
    fn cmp(&self, other: &Self) -> CmpOrdering {
        other
            .deadline
            .cmp(&self.deadline)
            .then_with(|| other.order.cmp(&self.order))
            .then_with(|| other.timer_id.cmp(&self.timer_id))
    }
}

impl PartialOrd for ScheduledTimerKey {
    fn partial_cmp(&self, other: &Self) -> Option<CmpOrdering> {
        Some(self.cmp(other))
    }
}

struct ScheduledTimerEntry {
    deadline: Instant,
    order: u64,
    kind: HostTimerOperationKind,
    job: Arc<dyn ScheduledHostTimer>,
}

#[derive(Default)]
struct HostTimerRuntimeState {
    shutting_down: bool,
    shutdown_reason: Option<String>,
    pending: BTreeMap<u64, ScheduledTimerEntry>,
    heap: BinaryHeap<ScheduledTimerKey>,
    telemetry: HostTimerRuntimeTelemetryState,
}

struct HostTimerRuntimeShared {
    next_timer_id: AtomicU64,
    next_timer_order: AtomicU64,
    state: Mutex<HostTimerRuntimeState>,
    condvar: Condvar,
}

impl HostTimerRuntimeShared {
    fn new() -> Self {
        Self {
            next_timer_id: AtomicU64::new(1),
            next_timer_order: AtomicU64::new(1),
            state: Mutex::new(HostTimerRuntimeState::default()),
            condvar: Condvar::new(),
        }
    }

    fn reserve_timer_id(&self) -> u64 {
        self.next_timer_id.fetch_add(1, Ordering::Relaxed)
    }

    fn schedule_reserved(
        &self,
        timer_id: u64,
        delay: Duration,
        kind: HostTimerOperationKind,
        job: Arc<dyn ScheduledHostTimer>,
    ) -> Result<(), HostTimerSubmitError> {
        let order = self.next_timer_order.fetch_add(1, Ordering::Relaxed);
        let deadline = Instant::now() + delay;
        let mut state = self
            .state
            .lock()
            .expect("host timer runtime state mutex poisoned");
        if state.shutting_down {
            return Err(HostTimerSubmitError::ShuttingDown);
        }
        state.pending.insert(
            timer_id,
            ScheduledTimerEntry {
                deadline,
                order,
                kind,
                job,
            },
        );
        state.heap.push(ScheduledTimerKey {
            timer_id,
            deadline,
            order,
        });
        let pending_len = state.pending.len();
        state.telemetry.record_submission(kind, pending_len);
        self.condvar.notify_all();
        Ok(())
    }

    fn reschedule_interval(
        &self,
        timer_id: u64,
        delay: Duration,
        job: Arc<dyn ScheduledHostTimer>,
    ) -> Result<(), HostTimerSubmitError> {
        let order = self.next_timer_order.fetch_add(1, Ordering::Relaxed);
        let deadline = Instant::now() + delay;
        let mut state = self
            .state
            .lock()
            .expect("host timer runtime state mutex poisoned");
        if state.shutting_down {
            return Err(HostTimerSubmitError::ShuttingDown);
        }
        state.pending.insert(
            timer_id,
            ScheduledTimerEntry {
                deadline,
                order,
                kind: HostTimerOperationKind::Interval,
                job,
            },
        );
        state.heap.push(ScheduledTimerKey {
            timer_id,
            deadline,
            order,
        });
        state.telemetry.max_pending_timers =
            state.telemetry.max_pending_timers.max(state.pending.len());
        self.condvar.notify_all();
        Ok(())
    }

    fn cancel_pending(
        &self,
        timer_id: u64,
    ) -> Option<(HostTimerOperationKind, Arc<dyn ScheduledHostTimer>)> {
        let mut state = self
            .state
            .lock()
            .expect("host timer runtime state mutex poisoned");
        state
            .pending
            .remove(&timer_id)
            .map(|entry| (entry.kind, entry.job))
    }

    fn record_fired(&self, kind: HostTimerOperationKind, lateness: Duration) {
        let mut state = self
            .state
            .lock()
            .expect("host timer runtime state mutex poisoned");
        state.telemetry.record_fired(kind, lateness);
    }

    fn record_cancelled(&self, kind: HostTimerOperationKind) {
        let mut state = self
            .state
            .lock()
            .expect("host timer runtime state mutex poisoned");
        state.telemetry.record_cancelled(kind);
    }

    fn record_dispatch_failure(&self) {
        let mut state = self
            .state
            .lock()
            .expect("host timer runtime state mutex poisoned");
        state.telemetry.dispatch_failures += 1;
    }

    fn shutdown_reason(&self) -> Option<String> {
        self.state
            .lock()
            .expect("host timer runtime state mutex poisoned")
            .shutdown_reason
            .clone()
    }

    fn is_shutting_down(&self) -> bool {
        self.state
            .lock()
            .expect("host timer runtime state mutex poisoned")
            .shutting_down
    }

    fn telemetry_snapshot(&self) -> HostTimerRuntimeTelemetrySnapshot {
        let state = self
            .state
            .lock()
            .expect("host timer runtime state mutex poisoned");
        let mut pending_timeouts = 0usize;
        let mut pending_intervals = 0usize;
        for entry in state.pending.values() {
            match entry.kind {
                HostTimerOperationKind::Timeout => pending_timeouts += 1,
                HostTimerOperationKind::Interval => pending_intervals += 1,
            }
        }
        HostTimerRuntimeTelemetrySnapshot {
            pending_timeouts,
            pending_intervals,
            submitted_timeouts: state.telemetry.submitted_timeouts,
            submitted_intervals: state.telemetry.submitted_intervals,
            fired_timeouts: state.telemetry.fired_timeouts,
            fired_intervals: state.telemetry.fired_intervals,
            cancelled_timeouts: state.telemetry.cancelled_timeouts,
            cancelled_intervals: state.telemetry.cancelled_intervals,
            dispatch_failures: state.telemetry.dispatch_failures,
            max_pending_timers: state.telemetry.max_pending_timers,
            last_lateness: state.telemetry.last_lateness,
            max_lateness: state.telemetry.max_lateness,
        }
    }

    fn begin_shutdown(&self, reason: Option<String>) {
        let pending_jobs = {
            let mut state = self
                .state
                .lock()
                .expect("host timer runtime state mutex poisoned");
            if state.shutting_down {
                Vec::new()
            } else {
                state.shutting_down = true;
                state.shutdown_reason = reason.clone();
                std::mem::take(&mut state.pending)
                    .into_values()
                    .map(|entry| (entry.kind, entry.job))
                    .collect::<Vec<_>>()
            }
        };
        for (kind, job) in pending_jobs {
            job.cancel_pending(reason.clone());
            self.record_cancelled(kind);
        }
        self.condvar.notify_all();
    }

    fn next_due_job(
        &self,
    ) -> Option<(
        HostTimerOperationKind,
        Arc<dyn ScheduledHostTimer>,
        Duration,
    )> {
        let mut state = self
            .state
            .lock()
            .expect("host timer runtime state mutex poisoned");
        loop {
            while let Some(top) = state.heap.peek().copied() {
                let is_current = state.pending.get(&top.timer_id).is_some_and(|entry| {
                    entry.deadline == top.deadline && entry.order == top.order
                });
                if is_current {
                    break;
                }
                state.heap.pop();
            }

            if let Some(top) = state.heap.peek().copied() {
                let now = Instant::now();
                if top.deadline > now {
                    let delay = top.deadline.saturating_duration_since(now);
                    let (next_state, _) = self
                        .condvar
                        .wait_timeout(state, delay)
                        .expect("host timer runtime state mutex poisoned while waiting");
                    state = next_state;
                    continue;
                }

                state.heap.pop();
                if let Some(entry) = state.pending.remove(&top.timer_id) {
                    return Some((
                        entry.kind,
                        entry.job,
                        now.saturating_duration_since(entry.deadline),
                    ));
                }
                continue;
            }

            if state.shutting_down {
                return None;
            }

            state = self
                .condvar
                .wait(state)
                .expect("host timer runtime state mutex poisoned while waiting");
        }
    }
}

trait ScheduledHostTimer: Send + Sync {
    fn fire(self: Arc<Self>, shared: &Arc<HostTimerRuntimeShared>, lateness: Duration);
    fn cancel_pending(&self, reason: Option<String>);
}

#[derive(Clone)]
pub struct HostTimerTask<T> {
    inner: Arc<HostTimerTaskInner<T>>,
}

impl<T> HostTimerTask<T> {
    pub fn state(&self) -> HostTimerTaskState {
        self.inner.state()
    }

    pub fn delay(&self) -> Duration {
        self.inner.delay
    }

    pub fn cancel(&self, reason: Option<String>) -> bool {
        let Some(shared) = self.inner.runtime.upgrade() else {
            return false;
        };
        let Some((kind, job)) = shared.cancel_pending(self.inner.timer_id) else {
            return false;
        };
        job.cancel_pending(reason);
        shared.record_cancelled(kind);
        true
    }

    pub fn telemetry_snapshot(&self) -> HostTimerTaskTelemetrySnapshot {
        self.inner.telemetry_snapshot()
    }

    pub fn join(self) -> VThreadResult<T> {
        self.inner.wait_for_result()
    }
}

struct HostTimerTaskSharedState<T> {
    lifecycle: HostTimerTaskState,
    result: Option<VThreadResult<T>>,
    fire_count: usize,
    last_lateness: Option<Duration>,
    callback_async_id: Option<u64>,
    callback_trigger_async_id: Option<u64>,
    callback_home_domain: Option<AsyncContextDomain>,
    last_error: Option<String>,
}

impl<T> Default for HostTimerTaskSharedState<T> {
    fn default() -> Self {
        Self {
            lifecycle: HostTimerTaskState::Pending,
            result: None,
            fire_count: 0,
            last_lateness: None,
            callback_async_id: None,
            callback_trigger_async_id: None,
            callback_home_domain: None,
            last_error: None,
        }
    }
}

struct HostTimerTaskInner<T> {
    runtime: Weak<HostTimerRuntimeShared>,
    timer_id: u64,
    delay: Duration,
    async_resource: AsyncResourceHandle,
    gc_root_record: PublishedVThreadRootRecord,
    task_handle_roots: Vec<GcRootValue>,
    state: Mutex<HostTimerTaskSharedState<T>>,
    condvar: Condvar,
}

impl<T> HostTimerTaskInner<T> {
    fn new(
        runtime: &Arc<HostTimerRuntimeShared>,
        timer_id: u64,
        delay: Duration,
        async_resource: AsyncResourceHandle,
        gc_root_record: PublishedVThreadRootRecord,
        task_handle_roots: Vec<GcRootValue>,
    ) -> Self {
        Self {
            runtime: Arc::downgrade(runtime),
            timer_id,
            delay,
            async_resource,
            gc_root_record,
            task_handle_roots,
            state: Mutex::new(HostTimerTaskSharedState::default()),
            condvar: Condvar::new(),
        }
    }

    fn state(&self) -> HostTimerTaskState {
        self.state
            .lock()
            .expect("host timer task state mutex poisoned")
            .lifecycle
    }

    fn telemetry_snapshot(&self) -> HostTimerTaskTelemetrySnapshot {
        let state = self
            .state
            .lock()
            .expect("host timer task state mutex poisoned");
        HostTimerTaskTelemetrySnapshot {
            state: state.lifecycle,
            delay: self.delay,
            fire_count: state.fire_count,
            last_lateness: state.last_lateness,
            callback_async_id: state.callback_async_id,
            callback_trigger_async_id: state.callback_trigger_async_id,
            callback_home_domain: state.callback_home_domain,
            last_error: state.last_error.clone(),
        }
    }

    fn mark_queued(&self, lateness: Duration) -> bool {
        let mut state = self
            .state
            .lock()
            .expect("host timer task state mutex poisoned");
        if state.lifecycle != HostTimerTaskState::Pending {
            return false;
        }
        state.lifecycle = HostTimerTaskState::Queued;
        state.fire_count = 1;
        state.last_lateness = Some(lateness);
        drop(state);
        self.gc_root_record
            .transition(VThreadRootKind::PendingTask)
            .expect("host timer timeout roots should transition to pending-task state");
        true
    }

    fn start_running(&self) -> bool {
        let mut state = self
            .state
            .lock()
            .expect("host timer task state mutex poisoned");
        if state.lifecycle != HostTimerTaskState::Queued {
            return false;
        }
        state.lifecycle = HostTimerTaskState::Running;
        drop(state);
        self.gc_root_record
            .transition(VThreadRootKind::RunningTask)
            .expect("host timer timeout roots should transition to running-task state");
        true
    }

    fn settle(&self, result: VThreadResult<T>, snapshot: Option<AsyncContextSnapshot>) {
        if self.task_handle_roots.is_empty() {
            self.gc_root_record
                .retire()
                .expect("settled host timer timeout roots should retire");
        } else {
            self.gc_root_record
                .transition_with_roots(VThreadRootKind::TaskHandle, self.task_handle_roots.clone())
                .expect("settled host timer timeout roots should transition to task-handle state");
        }

        let outcome = if result.is_ok() {
            HostTimerTaskState::Fulfilled
        } else {
            HostTimerTaskState::Rejected
        };
        let mut state = self
            .state
            .lock()
            .expect("host timer task state mutex poisoned");
        state.lifecycle = outcome;
        if let Some(snapshot) = snapshot {
            state.callback_async_id = Some(snapshot.async_id());
            state.callback_trigger_async_id = Some(snapshot.trigger_async_id());
            state.callback_home_domain = Some(snapshot.home_domain());
        }
        state.last_error = result.as_ref().err().map(ToString::to_string);
        state.result = Some(result);
        drop(state);
        self.condvar.notify_all();
    }

    fn dispatch_failed(&self, error: VThreadError) {
        let mut state = self
            .state
            .lock()
            .expect("host timer task state mutex poisoned");
        if state.lifecycle.is_terminal() {
            return;
        }
        state.lifecycle = HostTimerTaskState::Rejected;
        state.last_error = Some(error.to_string());
        state.result = Some(Err(error));
        drop(state);
        self.gc_root_record
            .retire()
            .expect("failed host timer timeout roots should retire");
        self.async_resource.destroy();
        self.condvar.notify_all();
    }

    fn cancel_pending(&self, reason: Option<String>) {
        let mut state = self
            .state
            .lock()
            .expect("host timer task state mutex poisoned");
        if state.lifecycle != HostTimerTaskState::Pending {
            return;
        }
        state.lifecycle = HostTimerTaskState::Cancelled;
        state.last_error = reason.clone();
        state.result = Some(Err(VThreadError::Cancelled {
            reason: reason.clone(),
        }));
        drop(state);
        self.gc_root_record
            .retire()
            .expect("cancelled host timer timeout roots should retire");
        self.async_resource.destroy();
        self.condvar.notify_all();
    }

    fn queued_callback_cancelled(&self, reason: Option<String>) {
        let mut state = self
            .state
            .lock()
            .expect("host timer task state mutex poisoned");
        if state.lifecycle.is_terminal() {
            return;
        }
        state.lifecycle = HostTimerTaskState::Cancelled;
        state.last_error = reason.clone();
        state.result = Some(Err(VThreadError::Cancelled { reason }));
        drop(state);
        self.gc_root_record
            .retire()
            .expect("cancelled queued host timer timeout roots should retire");
        self.condvar.notify_all();
    }

    fn wait_for_result(&self) -> VThreadResult<T> {
        let mut state = self
            .state
            .lock()
            .expect("host timer task state mutex poisoned");
        while !state.lifecycle.is_terminal() {
            state = self
                .condvar
                .wait(state)
                .expect("host timer task state mutex poisoned while waiting");
        }
        let result = state
            .result
            .take()
            .expect("host timer task result should exist when task is terminal");
        drop(state);
        self.gc_root_record
            .retire()
            .expect("consumed host timer task-handle roots should retire");
        result
    }
}

struct TimeoutJob<T, F>
where
    T: Send + 'static,
    F: FnOnce() -> VThreadResult<T> + Send + 'static,
{
    owner: VThread,
    owner_async_context: AsyncContextRuntime,
    inner: Arc<HostTimerTaskInner<T>>,
    callback: Mutex<Option<F>>,
}

impl<T, F> ScheduledHostTimer for TimeoutJob<T, F>
where
    T: Send + 'static,
    F: FnOnce() -> VThreadResult<T> + Send + 'static,
{
    fn fire(self: Arc<Self>, shared: &Arc<HostTimerRuntimeShared>, lateness: Duration) {
        if !self.inner.mark_queued(lateness) {
            return;
        }
        let Some(callback) = self
            .callback
            .lock()
            .expect("host timer timeout callback mutex poisoned")
            .take()
        else {
            return;
        };
        let inner = self.inner.clone();
        let callback_inner = inner.clone();
        let callback_async_context = self.owner_async_context.clone();
        match self.owner.queue_async_callback_with_cancel_hook(
            inner.async_resource.clone(),
            {
                let inner = inner.clone();
                move |reason| inner.queued_callback_cancelled(reason)
            },
            move || {
                if !callback_inner.start_running() {
                    return Ok(());
                }
                let result = callback();
                let callback_outcome = match result.as_ref() {
                    Ok(_) => Ok(()),
                    Err(error) => Err(error.clone()),
                };
                callback_inner.settle(result, callback_async_context.current_snapshot());
                callback_outcome
            },
        ) {
            Ok(_) => shared.record_fired(HostTimerOperationKind::Timeout, lateness),
            Err(error) => {
                shared.record_dispatch_failure();
                inner.dispatch_failed(error);
            }
        }
    }

    fn cancel_pending(&self, reason: Option<String>) {
        self.inner.cancel_pending(reason);
    }
}

#[derive(Clone)]
pub struct HostTimerInterval {
    inner: Arc<HostTimerIntervalInner>,
}

impl HostTimerInterval {
    pub fn state(&self) -> HostTimerTaskState {
        self.inner.state()
    }

    pub fn fire_count(&self) -> usize {
        self.inner.fire_count()
    }

    pub fn clear(&self, reason: Option<String>) -> bool {
        let Some(shared) = self.inner.runtime.upgrade() else {
            return false;
        };
        if let Some((kind, job)) = shared.cancel_pending(self.inner.timer_id) {
            job.cancel_pending(reason);
            shared.record_cancelled(kind);
            return true;
        }
        self.inner.request_clear(reason)
    }

    pub fn telemetry_snapshot(&self) -> HostTimerTaskTelemetrySnapshot {
        self.inner.telemetry_snapshot()
    }

    pub fn wait(self) -> VThreadResult<()> {
        self.inner.wait_for_result()
    }
}

impl Drop for HostTimerInterval {
    fn drop(&mut self) {
        if Arc::strong_count(&self.inner) == 1 {
            let _ = self.clear(Some("host timer interval handle dropped".to_string()));
        }
    }
}

struct HostTimerIntervalSharedState {
    lifecycle: HostTimerTaskState,
    result: Option<VThreadResult<()>>,
    fire_count: usize,
    last_lateness: Option<Duration>,
    callback_async_id: Option<u64>,
    callback_trigger_async_id: Option<u64>,
    callback_home_domain: Option<AsyncContextDomain>,
    last_error: Option<String>,
    clear_requested: bool,
    clear_reason: Option<String>,
    post_callback_finalize: Option<HostTimerIntervalFinalize>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum HostTimerIntervalFinalize {
    Cancelled,
    Rejected,
}

impl Default for HostTimerIntervalSharedState {
    fn default() -> Self {
        Self {
            lifecycle: HostTimerTaskState::Pending,
            result: None,
            fire_count: 0,
            last_lateness: None,
            callback_async_id: None,
            callback_trigger_async_id: None,
            callback_home_domain: None,
            last_error: None,
            clear_requested: false,
            clear_reason: None,
            post_callback_finalize: None,
        }
    }
}

struct HostTimerIntervalInner {
    runtime: Weak<HostTimerRuntimeShared>,
    owner: VThread,
    owner_async_context: AsyncContextRuntime,
    timer_id: u64,
    delay: Duration,
    async_resource: AsyncResourceHandle,
    timer_root_record: PublishedVThreadRootRecord,
    handle_root_record: Option<PublishedVThreadRootRecord>,
    queue_roots: Vec<GcRootValue>,
    callback: Mutex<Box<dyn FnMut() -> VThreadResult<()> + Send>>,
    state: Mutex<HostTimerIntervalSharedState>,
    condvar: Condvar,
}

impl HostTimerIntervalInner {
    fn new(
        runtime: &Arc<HostTimerRuntimeShared>,
        owner: VThread,
        timer_id: u64,
        delay: Duration,
        async_resource: AsyncResourceHandle,
        timer_root_record: PublishedVThreadRootRecord,
        handle_root_record: Option<PublishedVThreadRootRecord>,
        queue_roots: Vec<GcRootValue>,
        callback: Box<dyn FnMut() -> VThreadResult<()> + Send>,
    ) -> Self {
        let owner_async_context = owner.async_context();
        Self {
            runtime: Arc::downgrade(runtime),
            owner,
            owner_async_context,
            timer_id,
            delay,
            async_resource,
            timer_root_record,
            handle_root_record,
            queue_roots,
            callback: Mutex::new(callback),
            state: Mutex::new(HostTimerIntervalSharedState::default()),
            condvar: Condvar::new(),
        }
    }

    fn state(&self) -> HostTimerTaskState {
        self.state
            .lock()
            .expect("host timer interval state mutex poisoned")
            .lifecycle
    }

    fn fire_count(&self) -> usize {
        self.state
            .lock()
            .expect("host timer interval state mutex poisoned")
            .fire_count
    }

    fn telemetry_snapshot(&self) -> HostTimerTaskTelemetrySnapshot {
        let state = self
            .state
            .lock()
            .expect("host timer interval state mutex poisoned");
        HostTimerTaskTelemetrySnapshot {
            state: state.lifecycle,
            delay: self.delay,
            fire_count: state.fire_count,
            last_lateness: state.last_lateness,
            callback_async_id: state.callback_async_id,
            callback_trigger_async_id: state.callback_trigger_async_id,
            callback_home_domain: state.callback_home_domain,
            last_error: state.last_error.clone(),
        }
    }

    fn mark_queued(&self, lateness: Duration) -> bool {
        let mut state = self
            .state
            .lock()
            .expect("host timer interval state mutex poisoned");
        if state.lifecycle != HostTimerTaskState::Pending {
            return false;
        }
        state.lifecycle = HostTimerTaskState::Queued;
        state.last_lateness = Some(lateness);
        drop(state);
        self.timer_root_record
            .transition(VThreadRootKind::PendingTask)
            .expect("host timer interval roots should transition to pending-task state");
        true
    }

    fn start_running(&self) -> bool {
        let mut state = self
            .state
            .lock()
            .expect("host timer interval state mutex poisoned");
        if state.lifecycle != HostTimerTaskState::Queued {
            return false;
        }
        state.lifecycle = HostTimerTaskState::Running;
        state.fire_count += 1;
        drop(state);
        self.timer_root_record
            .transition(VThreadRootKind::RunningTask)
            .expect("host timer interval roots should transition to running-task state");
        true
    }

    fn request_clear(&self, reason: Option<String>) -> bool {
        let mut state = self
            .state
            .lock()
            .expect("host timer interval state mutex poisoned");
        match state.lifecycle {
            HostTimerTaskState::Pending => false,
            HostTimerTaskState::Queued | HostTimerTaskState::Running => {
                if !state.clear_requested {
                    state.clear_requested = true;
                    state.clear_reason = reason;
                }
                true
            }
            HostTimerTaskState::Fulfilled
            | HostTimerTaskState::Rejected
            | HostTimerTaskState::Cancelled => false,
        }
    }

    fn cancel_armed(&self, reason: Option<String>) {
        let mut state = self
            .state
            .lock()
            .expect("host timer interval state mutex poisoned");
        if state.lifecycle != HostTimerTaskState::Pending {
            return;
        }
        state.lifecycle = HostTimerTaskState::Cancelled;
        state.last_error = reason.clone();
        state.result = Some(Err(VThreadError::Cancelled { reason }));
        drop(state);
        self.retire_records_and_destroy();
        self.condvar.notify_all();
    }

    fn queued_callback_cancelled(&self, reason: Option<String>) {
        let mut state = self
            .state
            .lock()
            .expect("host timer interval state mutex poisoned");
        if state.lifecycle.is_terminal() {
            return;
        }
        state.lifecycle = HostTimerTaskState::Cancelled;
        state.last_error = reason.clone();
        state.result = Some(Err(VThreadError::Cancelled { reason }));
        drop(state);
        self.retire_records_and_destroy();
        self.condvar.notify_all();
    }

    fn run_callback(self: &Arc<Self>, shared: &Arc<HostTimerRuntimeShared>) -> VThreadResult<()> {
        if !self.start_running() {
            return Ok(());
        }
        let mut callback = self
            .callback
            .lock()
            .expect("host timer interval callback mutex poisoned");
        let result = callback();
        {
            let mut state = self
                .state
                .lock()
                .expect("host timer interval state mutex poisoned");
            if let Some(snapshot) = self.owner_async_context.current_snapshot() {
                state.callback_async_id = Some(snapshot.async_id());
                state.callback_trigger_async_id = Some(snapshot.trigger_async_id());
                state.callback_home_domain = Some(snapshot.home_domain());
            }
            state.last_error = result.as_ref().err().map(ToString::to_string);
        }
        drop(callback);

        match result {
            Ok(()) => {
                self.finish_success(shared);
                Ok(())
            }
            Err(error) => {
                self.finish_error(error.clone());
                Err(error)
            }
        }
    }

    fn finish_success(self: &Arc<Self>, shared: &Arc<HostTimerRuntimeShared>) {
        let (should_cancel, _cancel_reason) = {
            let mut state = self
                .state
                .lock()
                .expect("host timer interval state mutex poisoned");
            if state.clear_requested {
                state.lifecycle = HostTimerTaskState::Cancelled;
                state.result = Some(Err(VThreadError::Cancelled {
                    reason: state.clear_reason.clone(),
                }));
                state.last_error = state.clear_reason.clone();
                state.post_callback_finalize = Some(HostTimerIntervalFinalize::Cancelled);
                (true, state.clear_reason.clone())
            } else if shared.is_shutting_down() {
                let reason = shared.shutdown_reason();
                state.lifecycle = HostTimerTaskState::Cancelled;
                state.result = Some(Err(VThreadError::Cancelled {
                    reason: reason.clone(),
                }));
                state.last_error = reason.clone();
                state.post_callback_finalize = Some(HostTimerIntervalFinalize::Cancelled);
                (true, reason)
            } else {
                state.lifecycle = HostTimerTaskState::Pending;
                (false, None)
            }
        };

        if should_cancel {
            return;
        }

        self.timer_root_record
            .transition_with_roots(VThreadRootKind::Timer, self.queue_roots.clone())
            .expect("host timer interval roots should re-arm into timer state");
        if let Err(_) = shared.reschedule_interval(
            self.timer_id,
            self.delay,
            self.clone() as Arc<dyn ScheduledHostTimer>,
        ) {
            let reason = shared.shutdown_reason();
            {
                let mut state = self
                    .state
                    .lock()
                    .expect("host timer interval state mutex poisoned");
                state.lifecycle = HostTimerTaskState::Cancelled;
                state.result = Some(Err(VThreadError::Cancelled {
                    reason: reason.clone(),
                }));
                state.last_error = reason.clone();
                state.post_callback_finalize = Some(HostTimerIntervalFinalize::Cancelled);
            }
        }
    }

    fn finish_error(&self, error: VThreadError) {
        let mut state = self
            .state
            .lock()
            .expect("host timer interval state mutex poisoned");
        state.lifecycle = HostTimerTaskState::Rejected;
        state.last_error = Some(error.to_string());
        state.result = Some(Err(error));
        state.post_callback_finalize = Some(HostTimerIntervalFinalize::Rejected);
    }

    fn finalize_post_callback(&self, shared: &Arc<HostTimerRuntimeShared>) {
        let finalize = self
            .state
            .lock()
            .expect("host timer interval state mutex poisoned")
            .post_callback_finalize
            .take();
        match finalize {
            Some(HostTimerIntervalFinalize::Cancelled) => {
                self.retire_records_and_destroy();
                self.condvar.notify_all();
                shared.record_cancelled(HostTimerOperationKind::Interval);
            }
            Some(HostTimerIntervalFinalize::Rejected) => {
                self.retire_records_and_destroy();
                self.condvar.notify_all();
            }
            None => {}
        }
    }

    fn retire_records_and_destroy(&self) {
        self.timer_root_record
            .retire()
            .expect("host timer interval roots should retire");
        if let Some(handle_root_record) = &self.handle_root_record {
            handle_root_record
                .retire()
                .expect("host timer interval handle roots should retire");
        }
        self.async_resource.destroy();
    }

    fn wait_for_result(&self) -> VThreadResult<()> {
        let mut state = self
            .state
            .lock()
            .expect("host timer interval state mutex poisoned");
        while !state.lifecycle.is_terminal() {
            state = self
                .condvar
                .wait(state)
                .expect("host timer interval state mutex poisoned while waiting");
        }
        state
            .result
            .take()
            .expect("host timer interval result should exist when interval is terminal")
    }
}

impl ScheduledHostTimer for HostTimerIntervalInner {
    fn fire(self: Arc<Self>, shared: &Arc<HostTimerRuntimeShared>, lateness: Duration) {
        if !self.mark_queued(lateness) {
            return;
        }
        match self.owner.queue_retained_async_callback_with_cancel_hook(
            self.async_resource.clone(),
            {
                let interval = self.clone();
                move |reason| interval.queued_callback_cancelled(reason)
            },
            {
                let interval = self.clone();
                let shared = shared.clone();
                move || interval.finalize_post_callback(&shared)
            },
            {
                let interval = self.clone();
                let shared = shared.clone();
                move || interval.run_callback(&shared)
            },
        ) {
            Ok(_) => shared.record_fired(HostTimerOperationKind::Interval, lateness),
            Err(error) => {
                shared.record_dispatch_failure();
                self.finish_error(error);
            }
        }
    }

    fn cancel_pending(&self, reason: Option<String>) {
        self.cancel_armed(reason);
    }
}

pub struct HostTimerRuntime {
    shared: Arc<HostTimerRuntimeShared>,
    worker: Option<JoinHandle<()>>,
}

impl HostTimerRuntime {
    pub fn new() -> Result<Self, HostTimerRuntimeInitError> {
        let shared = Arc::new(HostTimerRuntimeShared::new());
        let worker_shared = shared.clone();
        let worker = thread::Builder::new()
            .name("ts4-host-timer".to_string())
            .spawn(move || host_timer_worker(worker_shared))
            .map_err(HostTimerRuntimeInitError::Spawn)?;
        Ok(Self {
            shared,
            worker: Some(worker),
        })
    }

    pub fn telemetry_snapshot(&self) -> HostTimerRuntimeTelemetrySnapshot {
        self.shared.telemetry_snapshot()
    }

    pub fn set_timeout<T, F>(
        &self,
        owner: &VThread,
        delay: Duration,
        callback: F,
    ) -> Result<HostTimerTask<T>, HostTimerSubmitError>
    where
        T: Send + 'static,
        F: FnOnce() -> VThreadResult<T> + Send + 'static,
    {
        self.set_timeout_with_gc_roots(owner, delay, VThreadGcTaskRoots::default(), callback)
    }

    pub fn set_timeout_with_gc_roots<T, F>(
        &self,
        owner: &VThread,
        delay: Duration,
        gc_roots: VThreadGcTaskRoots,
        callback: F,
    ) -> Result<HostTimerTask<T>, HostTimerSubmitError>
    where
        T: Send + 'static,
        F: FnOnce() -> VThreadResult<T> + Send + 'static,
    {
        let async_resource = owner.async_context().create_resource(
            AsyncResourceKind::Timer,
            AsyncContextDomain::VThread(owner.id()),
        );
        let VThreadGcTaskRoots {
            queue_roots,
            task_handle_roots,
        } = gc_roots;
        let gc_root_record = owner
            .gc_root_registry()
            .publish_record(VThreadRootKind::Timer, queue_roots);
        let timer_id = self.shared.reserve_timer_id();
        let inner = Arc::new(HostTimerTaskInner::new(
            &self.shared,
            timer_id,
            delay,
            async_resource,
            gc_root_record,
            task_handle_roots,
        ));
        let job = Arc::new(TimeoutJob {
            owner: owner.clone(),
            owner_async_context: owner.async_context(),
            inner: inner.clone(),
            callback: Mutex::new(Some(callback)),
        }) as Arc<dyn ScheduledHostTimer>;
        if let Err(error) =
            self.shared
                .schedule_reserved(timer_id, delay, HostTimerOperationKind::Timeout, job)
        {
            inner.cancel_pending(None);
            return Err(error);
        }
        Ok(HostTimerTask { inner })
    }

    pub fn set_interval<F>(
        &self,
        owner: &VThread,
        delay: Duration,
        callback: F,
    ) -> Result<HostTimerInterval, HostTimerSubmitError>
    where
        F: FnMut() -> VThreadResult<()> + Send + 'static,
    {
        self.set_interval_with_gc_roots(owner, delay, VThreadGcTaskRoots::default(), callback)
    }

    pub fn set_interval_with_gc_roots<F>(
        &self,
        owner: &VThread,
        delay: Duration,
        gc_roots: VThreadGcTaskRoots,
        callback: F,
    ) -> Result<HostTimerInterval, HostTimerSubmitError>
    where
        F: FnMut() -> VThreadResult<()> + Send + 'static,
    {
        let async_resource = owner.async_context().create_resource(
            AsyncResourceKind::Timer,
            AsyncContextDomain::VThread(owner.id()),
        );
        let VThreadGcTaskRoots {
            queue_roots,
            task_handle_roots,
        } = gc_roots;
        let timer_root_record = owner
            .gc_root_registry()
            .publish_record(VThreadRootKind::Timer, queue_roots.clone());
        let handle_root_record = (!task_handle_roots.is_empty()).then(|| {
            owner
                .gc_root_registry()
                .publish_record(VThreadRootKind::IntervalHandle, task_handle_roots)
        });
        let timer_id = self.shared.reserve_timer_id();
        let interval = Arc::new(HostTimerIntervalInner::new(
            &self.shared,
            owner.clone(),
            timer_id,
            delay,
            async_resource,
            timer_root_record,
            handle_root_record,
            queue_roots,
            Box::new(callback),
        ));
        if let Err(error) = self.shared.schedule_reserved(
            timer_id,
            delay,
            HostTimerOperationKind::Interval,
            interval.clone() as Arc<dyn ScheduledHostTimer>,
        ) {
            interval.cancel_armed(None);
            return Err(error);
        }
        Ok(HostTimerInterval { inner: interval })
    }
}

impl Drop for HostTimerRuntime {
    fn drop(&mut self) {
        self.shared
            .begin_shutdown(Some("host timer runtime dropped".to_string()));
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

fn host_timer_worker(shared: Arc<HostTimerRuntimeShared>) {
    while let Some((_kind, job, lateness)) = shared.next_due_job() {
        job.fire(&shared, lateness);
    }
}
