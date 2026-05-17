use super::async_context::{
    AsyncContextDomain, AsyncContextRuntime, AsyncResourceHandle, AsyncResourceKind,
};
use super::gc::tracing_descriptor::Value as GcRootValue;
use super::gc::vthread_roots::{
    PublishedVThreadRootRecord, VThreadRootKind, VThreadRootRegistry, VThreadRootSnapshot,
};
use super::sync::{
    VThreadMutex, VThreadMutexGuard, VThreadMutexSnapshot, VThreadMutexTelemetry, VThreadReadGuard,
    VThreadRwLock, VThreadRwLockSnapshot, VThreadRwLockTelemetry, VThreadWriteGuard,
};
use std::cell::RefCell;
use std::cmp::Ordering as CmpOrdering;
use std::collections::{BTreeMap, BinaryHeap, VecDeque};
use std::fmt;
use std::future::Future;
use std::marker::PhantomData;
use std::pin::Pin;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex, Weak};
use std::task::{Context, Poll, Waker};
use std::thread;
use std::time::{Duration, Instant};

static NEXT_VTHREAD_ID: AtomicUsize = AtomicUsize::new(1);
static NEXT_MAILBOX_ID: AtomicUsize = AtomicUsize::new(1);

thread_local! {
    static CURRENT_VTHREAD_EXECUTION: RefCell<Option<CurrentVThreadExecution>> = const {
        RefCell::new(None)
    };
    static CURRENT_VTHREAD_INTERRUPTION: RefCell<Option<VThreadInterruptionCheckpoint>> = const {
        RefCell::new(None)
    };
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct CurrentVThreadExecution {
    pub vthread_id: usize,
    pub vthread_name: Option<String>,
    pub work_class: &'static str,
}

pub(crate) fn current_vthread_execution() -> Option<CurrentVThreadExecution> {
    CURRENT_VTHREAD_EXECUTION.with(|execution| execution.borrow().clone())
}

fn next_mailbox_id() -> usize {
    NEXT_MAILBOX_ID.fetch_add(1, Ordering::Relaxed)
}

pub type VThreadResult<T> = Result<T, VThreadError>;

#[derive(Clone)]
pub(crate) struct VThreadInterruptionCheckpoint {
    owner: Weak<VThreadInner>,
    run_id: u64,
}

impl VThreadInterruptionCheckpoint {
    pub(crate) fn check(&self) -> VThreadResult<()> {
        let Some(owner) = self.owner.upgrade() else {
            return Ok(());
        };
        owner.check_interruption(self.run_id)
    }
}

pub(crate) fn current_vthread_interruption_checkpoint() -> Option<VThreadInterruptionCheckpoint> {
    CURRENT_VTHREAD_INTERRUPTION.with(|checkpoint| checkpoint.borrow().clone())
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum VThreadState {
    #[default]
    Cold,
    Idle,
    Running,
    ShuttingDown,
    Terminated,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum VThreadTaskState {
    #[default]
    Pending,
    Running,
    Fulfilled,
    Rejected,
    Cancelled,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ShutdownMode {
    #[default]
    Drain,
    CancelPending,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ShutdownRequest {
    pub mode: ShutdownMode,
    pub reason: Option<String>,
}

impl ShutdownRequest {
    pub fn drain() -> Self {
        Self {
            mode: ShutdownMode::Drain,
            reason: None,
        }
    }

    pub fn cancel_pending() -> Self {
        Self {
            mode: ShutdownMode::CancelPending,
            reason: None,
        }
    }

    pub fn with_reason(mut self, reason: impl Into<String>) -> Self {
        self.reason = Some(reason.into());
        self
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum VThreadError {
    Rejected(String),
    Cancelled {
        reason: Option<String>,
    },
    InvalidState {
        requested: &'static str,
        state: VThreadState,
        reason: Option<String>,
    },
}

impl VThreadError {
    pub fn rejected(message: impl Into<String>) -> Self {
        Self::Rejected(message.into())
    }
}

impl fmt::Display for VThreadError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Rejected(message) => write!(formatter, "task rejected: {message}"),
            Self::Cancelled { reason } => match reason {
                Some(reason) => write!(formatter, "task cancelled: {reason}"),
                None => formatter.write_str("task cancelled"),
            },
            Self::InvalidState {
                requested,
                state,
                reason,
            } => match reason {
                Some(reason) => write!(
                    formatter,
                    "{requested} is invalid while vthread is {state:?}: {reason}"
                ),
                None => write!(
                    formatter,
                    "{requested} is invalid while vthread is {state:?}"
                ),
            },
        }
    }
}

impl std::error::Error for VThreadError {}

impl From<String> for VThreadError {
    fn from(value: String) -> Self {
        Self::Rejected(value)
    }
}

impl From<&str> for VThreadError {
    fn from(value: &str) -> Self {
        Self::Rejected(value.to_string())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VThreadTransferError {
    Detached,
}

impl fmt::Display for VThreadTransferError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Detached => formatter.write_str("transfer handle is detached"),
        }
    }
}

impl std::error::Error for VThreadTransferError {}

impl From<VThreadTransferError> for VThreadError {
    fn from(value: VThreadTransferError) -> Self {
        Self::rejected(value.to_string())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VThreadOwnedState {
    Attached,
    Detached,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VThreadImmutable<T> {
    value: T,
}

impl<T> VThreadImmutable<T> {
    pub fn new(value: T) -> Self {
        Self { value }
    }

    pub fn as_ref(&self) -> &T {
        &self.value
    }

    pub fn into_inner(self) -> T {
        self.value
    }
}

impl<T> AsRef<T> for VThreadImmutable<T> {
    fn as_ref(&self) -> &T {
        self.as_ref()
    }
}

impl<T> VThreadImmutable<T>
where
    T: Clone,
{
    pub fn from_copy(value: &T) -> Self {
        Self {
            value: value.clone(),
        }
    }
}

pub struct VThreadOwnedTransfer<T> {
    value: Option<T>,
}

impl<T> VThreadOwnedTransfer<T> {
    pub fn into_inner(mut self) -> T {
        self.value
            .take()
            .expect("ownership transfer should contain a value until consumed")
    }

    pub fn into_owned(self) -> VThreadOwned<T> {
        VThreadOwned::new(self.into_inner())
    }
}

#[derive(Clone)]
pub struct VThreadOwned<T> {
    inner: Arc<Mutex<Option<T>>>,
}

impl<T> VThreadOwned<T> {
    pub fn new(value: T) -> Self {
        Self {
            inner: Arc::new(Mutex::new(Some(value))),
        }
    }

    pub fn state(&self) -> VThreadOwnedState {
        if self.is_detached() {
            VThreadOwnedState::Detached
        } else {
            VThreadOwnedState::Attached
        }
    }

    pub fn is_detached(&self) -> bool {
        self.inner
            .lock()
            .expect("ownership handle mutex poisoned")
            .is_none()
    }

    pub fn with<R>(&self, reader: impl FnOnce(&T) -> R) -> Result<R, VThreadTransferError> {
        let state = self.inner.lock().expect("ownership handle mutex poisoned");
        let value = state.as_ref().ok_or(VThreadTransferError::Detached)?;
        Ok(reader(value))
    }

    pub fn with_mut<R>(&self, writer: impl FnOnce(&mut T) -> R) -> Result<R, VThreadTransferError> {
        let mut state = self.inner.lock().expect("ownership handle mutex poisoned");
        let value = state.as_mut().ok_or(VThreadTransferError::Detached)?;
        Ok(writer(value))
    }

    pub fn detach_for_transfer(&self) -> Result<VThreadOwnedTransfer<T>, VThreadTransferError> {
        let mut state = self.inner.lock().expect("ownership handle mutex poisoned");
        let value = state.take().ok_or(VThreadTransferError::Detached)?;
        Ok(VThreadOwnedTransfer { value: Some(value) })
    }
}

#[derive(Clone)]
pub struct VThreadShared<T> {
    inner: Arc<VThreadMutex<T>>,
}

impl<T> VThreadShared<T> {
    pub fn new(value: T) -> Self {
        Self {
            inner: Arc::new(VThreadMutex::new(value)),
        }
    }

    pub fn lock(&self) -> VThreadMutexGuard<'_, T> {
        self.inner.lock()
    }

    pub fn try_lock(&self) -> Option<VThreadMutexGuard<'_, T>> {
        self.inner.try_lock()
    }

    pub fn snapshot(&self) -> VThreadMutexSnapshot {
        self.inner.snapshot()
    }

    pub fn telemetry(&self) -> VThreadMutexTelemetry {
        self.inner.telemetry()
    }

    pub fn strong_count(&self) -> usize {
        Arc::strong_count(&self.inner)
    }
}

#[derive(Clone)]
pub struct VThreadSharedReadWrite<T> {
    inner: Arc<VThreadRwLock<T>>,
}

impl<T> VThreadSharedReadWrite<T> {
    pub fn new(value: T) -> Self {
        Self {
            inner: Arc::new(VThreadRwLock::new(value)),
        }
    }

    pub fn read(&self) -> VThreadReadGuard<'_, T> {
        self.inner.read()
    }

    pub fn try_read(&self) -> Option<VThreadReadGuard<'_, T>> {
        self.inner.try_read()
    }

    pub fn write(&self) -> VThreadWriteGuard<'_, T> {
        self.inner.write()
    }

    pub fn try_write(&self) -> Option<VThreadWriteGuard<'_, T>> {
        self.inner.try_write()
    }

    pub fn snapshot(&self) -> VThreadRwLockSnapshot {
        self.inner.snapshot()
    }

    pub fn telemetry(&self) -> VThreadRwLockTelemetry {
        self.inner.telemetry()
    }

    pub fn strong_count(&self) -> usize {
        Arc::strong_count(&self.inner)
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct VThreadTelemetry {
    pub accepted_tasks: usize,
    pub accepted_async_callbacks: usize,
    pub accepted_mailbox_receives: usize,
    pub accepted_microtasks: usize,
    pub accepted_timers: usize,
    pub accepted_intervals: usize,
    pub fulfilled_tasks: usize,
    pub fulfilled_async_callbacks: usize,
    pub fulfilled_mailbox_receives: usize,
    pub fulfilled_microtasks: usize,
    pub fulfilled_timers: usize,
    pub fired_interval_callbacks: usize,
    pub rejected_tasks: usize,
    pub rejected_async_callbacks: usize,
    pub rejected_mailbox_receives: usize,
    pub rejected_microtasks: usize,
    pub rejected_timers: usize,
    pub rejected_intervals: usize,
    pub cancelled_tasks: usize,
    pub cancelled_async_callbacks: usize,
    pub cancelled_mailbox_receives: usize,
    pub cancelled_microtasks: usize,
    pub cancelled_timers: usize,
    pub cancelled_intervals: usize,
    pub rejected_submissions: usize,
    pub rejected_async_callback_submissions: usize,
    pub rejected_microtask_submissions: usize,
    pub rejected_timer_submissions: usize,
    pub rejected_interval_submissions: usize,
    pub worker_park_count: usize,
    pub worker_wake_count: usize,
    pub max_queue_depth: usize,
    pub max_microtask_depth: usize,
    pub max_timer_depth: usize,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct VThreadQueueSnapshot {
    pub task_depth: usize,
    pub microtask_depth: usize,
    pub timer_depth: usize,
    pub oldest_task_wait: Option<Duration>,
    pub oldest_microtask_wait: Option<Duration>,
    pub overdue_timer_count: usize,
    pub oldest_overdue_timer_wait: Option<Duration>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VThreadDiagnosticSnapshot {
    pub id: usize,
    pub name: Option<String>,
    pub state: VThreadState,
    pub current_work_class: Option<&'static str>,
    pub current_work_for: Option<Duration>,
    pub parked_for: Option<Duration>,
    pub last_progress_ago: Duration,
    pub queues: VThreadQueueSnapshot,
    pub telemetry: VThreadTelemetry,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ReadyWorkTurn {
    TaskQueue,
    Timer,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct VThreadGcTaskRoots {
    pub queue_roots: Vec<GcRootValue>,
    pub task_handle_roots: Vec<GcRootValue>,
}

impl VThreadGcTaskRoots {
    pub fn new(queue_roots: impl IntoIterator<Item = GcRootValue>) -> Self {
        Self {
            queue_roots: queue_roots.into_iter().collect(),
            task_handle_roots: Vec::new(),
        }
    }

    pub fn with_task_handle_roots(mut self, roots: impl IntoIterator<Item = GcRootValue>) -> Self {
        self.task_handle_roots = roots.into_iter().collect();
        self
    }

    pub fn is_empty(&self) -> bool {
        self.queue_roots.is_empty() && self.task_handle_roots.is_empty()
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct VThreadMailboxTelemetry {
    pub sent_messages: usize,
    pub delivered_messages: usize,
    pub rejected_sends: usize,
    pub rejected_receives: usize,
    pub cancelled_receives: usize,
    pub max_buffered_messages: usize,
    pub max_pending_receives: usize,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VThreadMailboxReceiveWaiterSnapshot {
    pub vthread_id: usize,
    pub vthread_name: Option<String>,
    pub work_class: &'static str,
    pub waiting_for: Duration,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct VThreadMailboxSnapshot {
    pub resource_id: usize,
    pub owner_id: usize,
    pub owner_name: Option<String>,
    pub closed_reason: Option<String>,
    pub buffered_messages: usize,
    pub pending_receives: usize,
    pub pending_receive_waiters: Vec<VThreadMailboxReceiveWaiterSnapshot>,
    pub telemetry: VThreadMailboxTelemetry,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VThreadMicrotaskKind {
    Callback,
    PromiseReaction,
    AwaitContinuation,
}

impl VThreadMicrotaskKind {
    fn async_resource_kind(self) -> AsyncResourceKind {
        match self {
            Self::Callback => AsyncResourceKind::QueueMicrotask,
            Self::PromiseReaction => AsyncResourceKind::PromiseReaction,
            Self::AwaitContinuation => AsyncResourceKind::AwaitContinuation,
        }
    }

    fn root_kind(self) -> VThreadRootKind {
        match self {
            Self::Callback => VThreadRootKind::Microtask,
            Self::PromiseReaction | Self::AwaitContinuation => VThreadRootKind::PromiseContinuation,
        }
    }

    fn requested_operation(self) -> &'static str {
        match self {
            Self::Callback => "queue_microtask",
            Self::PromiseReaction => "queue_promise_reaction",
            Self::AwaitContinuation => "queue_await_continuation",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum QueuedWorkClass {
    Task,
    AsyncCallback,
    MailboxReceive,
    Microtask,
    Timer,
    Interval,
}

impl QueuedWorkClass {
    fn label(self) -> &'static str {
        match self {
            Self::Task => "task",
            Self::AsyncCallback => "async-callback",
            Self::MailboxReceive => "mailbox-receive",
            Self::Microtask => "microtask",
            Self::Timer => "timer",
            Self::Interval => "interval",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct PendingTimerKey {
    deadline: Instant,
    order: u64,
    timer_id: u64,
}

impl Ord for PendingTimerKey {
    fn cmp(&self, other: &Self) -> CmpOrdering {
        other
            .deadline
            .cmp(&self.deadline)
            .then_with(|| other.order.cmp(&self.order))
            .then_with(|| other.timer_id.cmp(&self.timer_id))
    }
}

impl PartialOrd for PendingTimerKey {
    fn partial_cmp(&self, other: &Self) -> Option<CmpOrdering> {
        Some(self.cmp(other))
    }
}

struct PendingTimer {
    deadline: Instant,
    order: u64,
    queued: Box<dyn QueuedWork>,
}

#[derive(Clone)]
pub struct VThread {
    inner: Arc<VThreadInner>,
}

impl Default for VThread {
    fn default() -> Self {
        Self::new()
    }
}

impl VThread {
    pub fn new() -> Self {
        Self::with_name(None::<String>)
    }

    pub fn with_name(name: impl Into<Option<String>>) -> Self {
        Self::with_name_and_async_context(name, AsyncContextRuntime::new())
    }

    pub fn with_name_and_async_context(
        name: impl Into<Option<String>>,
        async_context: AsyncContextRuntime,
    ) -> Self {
        let id = NEXT_VTHREAD_ID.fetch_add(1, Ordering::Relaxed);
        Self {
            inner: Arc::new(VThreadInner {
                id,
                name: name.into(),
                async_context,
                gc_roots: VThreadRootRegistry::new(id),
                next_timer_id: AtomicU64::new(1),
                next_timer_order: AtomicU64::new(1),
                state: Mutex::new(VThreadSharedState::default()),
                condvar: Condvar::new(),
                shutdown_observers: Mutex::new(Vec::new()),
            }),
        }
    }

    pub fn id(&self) -> usize {
        self.inner.id
    }

    pub fn name(&self) -> Option<String> {
        self.inner.name.clone()
    }

    pub fn state(&self) -> VThreadState {
        let state = self
            .inner
            .state
            .lock()
            .expect("vthread state mutex poisoned");
        state.lifecycle
    }

    pub fn has_backing_thread(&self) -> bool {
        let state = self
            .inner
            .state
            .lock()
            .expect("vthread state mutex poisoned");
        state.worker_live
    }

    pub fn telemetry(&self) -> VThreadTelemetry {
        let state = self
            .inner
            .state
            .lock()
            .expect("vthread state mutex poisoned");
        state.telemetry
    }

    pub fn diagnostic_snapshot(&self) -> VThreadDiagnosticSnapshot {
        let state = self
            .inner
            .state
            .lock()
            .expect("vthread state mutex poisoned");
        let now = Instant::now();
        let oldest_task_wait = state
            .task_queue
            .front()
            .map(|queued| queued.queued_for(now));
        let oldest_microtask_wait = state
            .microtask_queue
            .front()
            .map(|queued| queued.queued_for(now));
        let mut overdue_timer_count = 0;
        let mut oldest_overdue_timer_wait = None;
        for timer in state.scheduled_timers.values() {
            if timer.deadline <= now {
                overdue_timer_count += 1;
                let overdue_for = now.saturating_duration_since(timer.deadline);
                oldest_overdue_timer_wait = Some(
                    oldest_overdue_timer_wait
                        .map(|current: Duration| current.max(overdue_for))
                        .unwrap_or(overdue_for),
                );
            }
        }

        VThreadDiagnosticSnapshot {
            id: self.inner.id,
            name: self.inner.name.clone(),
            state: state.lifecycle,
            current_work_class: state
                .current_work_class
                .map(|work_class| work_class.label()),
            current_work_for: state
                .current_work_started_at
                .map(|started| now.saturating_duration_since(started)),
            parked_for: state
                .parked_since
                .map(|started| now.saturating_duration_since(started)),
            last_progress_ago: now.saturating_duration_since(state.last_progress_at),
            queues: VThreadQueueSnapshot {
                task_depth: state.task_queue.len(),
                microtask_depth: state.microtask_queue.len(),
                timer_depth: state.scheduled_timers.len(),
                oldest_task_wait,
                oldest_microtask_wait,
                overdue_timer_count,
                oldest_overdue_timer_wait,
            },
            telemetry: state.telemetry,
        }
    }

    pub fn async_context(&self) -> AsyncContextRuntime {
        self.inner.async_context.clone()
    }

    pub fn gc_root_registry(&self) -> VThreadRootRegistry {
        self.inner.gc_roots.clone()
    }

    pub fn gc_root_snapshot(&self) -> VThreadRootSnapshot {
        self.inner.gc_roots.snapshot()
    }

    pub(crate) fn register_shutdown_observer(&self, observer: Weak<dyn VThreadShutdownObserver>) {
        self.inner.register_shutdown_observer(observer);
    }

    pub fn interruption_point() -> VThreadResult<()> {
        current_vthread_interruption_checkpoint()
            .map(|checkpoint| checkpoint.check())
            .unwrap_or(Ok(()))
    }

    pub fn run<T, F>(&self, task: F) -> VThreadResult<VThreadTask<T>>
    where
        T: Send + 'static,
        F: FnOnce() -> VThreadResult<T> + Send + 'static,
    {
        self.run_with_gc_roots(VThreadGcTaskRoots::default(), task)
    }

    pub fn run_with_gc_roots<T, F>(
        &self,
        gc_roots: VThreadGcTaskRoots,
        task: F,
    ) -> VThreadResult<VThreadTask<T>>
    where
        T: Send + 'static,
        F: FnOnce() -> VThreadResult<T> + Send + 'static,
    {
        let mut state = self
            .inner
            .state
            .lock()
            .expect("vthread state mutex poisoned");
        if matches!(
            state.lifecycle,
            VThreadState::ShuttingDown | VThreadState::Terminated
        ) {
            state.telemetry.rejected_submissions += 1;
            return Err(VThreadError::InvalidState {
                requested: "run",
                state: state.lifecycle,
                reason: state
                    .shutdown
                    .as_ref()
                    .and_then(|shutdown| shutdown.reason.clone()),
            });
        }

        if !state.worker_live {
            self.inner.spawn_worker_locked(&mut state)?;
        }

        let async_resource = self.inner.async_context.create_resource(
            AsyncResourceKind::VThreadTask,
            AsyncContextDomain::VThread(self.inner.id),
        );
        let VThreadGcTaskRoots {
            queue_roots,
            task_handle_roots,
        } = gc_roots;
        let gc_root_record = self
            .inner
            .gc_roots
            .publish_record(VThreadRootKind::PendingTask, queue_roots);
        let handle = Arc::new(TaskInner::new(
            Arc::downgrade(&self.inner),
            async_resource,
            gc_root_record,
            QueuedWorkClass::Task,
            Some(VThreadRootKind::RunningTask),
            task_handle_roots,
            None,
            true,
            None,
        ));
        let queued = Box::new(QueuedWorkRecord::new(
            handle.clone(),
            task,
            QueuedWorkClass::Task,
            None,
        )) as Box<dyn QueuedWork>;
        state.task_queue.push_back(queued);
        state.telemetry.accepted_tasks += 1;
        state.telemetry.max_queue_depth =
            state.telemetry.max_queue_depth.max(state.task_queue.len());
        self.inner.condvar.notify_one();
        drop(state);

        Ok(VThreadTask { inner: handle })
    }

    pub fn run_value<T, F>(&self, task: F) -> VThreadResult<VThreadTask<T>>
    where
        T: Send + 'static,
        F: FnOnce() -> T + Send + 'static,
    {
        self.run(move || Ok(task()))
    }

    pub fn queue_microtask<T, F>(&self, task: F) -> VThreadResult<VThreadTask<T>>
    where
        T: Send + 'static,
        F: FnOnce() -> VThreadResult<T> + Send + 'static,
    {
        self.enqueue_microtask_with_gc_roots(VThreadMicrotaskKind::Callback, [], task)
    }

    pub fn queue_microtask_with_gc_roots<T, F, I>(
        &self,
        gc_roots: I,
        task: F,
    ) -> VThreadResult<VThreadTask<T>>
    where
        T: Send + 'static,
        F: FnOnce() -> VThreadResult<T> + Send + 'static,
        I: IntoIterator<Item = GcRootValue>,
    {
        self.enqueue_microtask_with_gc_roots(VThreadMicrotaskKind::Callback, gc_roots, task)
    }

    pub fn queue_promise_reaction<T, F>(&self, task: F) -> VThreadResult<VThreadTask<T>>
    where
        T: Send + 'static,
        F: FnOnce() -> VThreadResult<T> + Send + 'static,
    {
        self.enqueue_microtask_with_gc_roots(VThreadMicrotaskKind::PromiseReaction, [], task)
    }

    pub fn queue_promise_reaction_with_gc_roots<T, F, I>(
        &self,
        gc_roots: I,
        task: F,
    ) -> VThreadResult<VThreadTask<T>>
    where
        T: Send + 'static,
        F: FnOnce() -> VThreadResult<T> + Send + 'static,
        I: IntoIterator<Item = GcRootValue>,
    {
        self.enqueue_microtask_with_gc_roots(VThreadMicrotaskKind::PromiseReaction, gc_roots, task)
    }

    pub fn queue_await_continuation<T, F>(&self, task: F) -> VThreadResult<VThreadTask<T>>
    where
        T: Send + 'static,
        F: FnOnce() -> VThreadResult<T> + Send + 'static,
    {
        self.enqueue_microtask_with_gc_roots(VThreadMicrotaskKind::AwaitContinuation, [], task)
    }

    pub fn queue_await_continuation_with_gc_roots<T, F, I>(
        &self,
        gc_roots: I,
        task: F,
    ) -> VThreadResult<VThreadTask<T>>
    where
        T: Send + 'static,
        F: FnOnce() -> VThreadResult<T> + Send + 'static,
        I: IntoIterator<Item = GcRootValue>,
    {
        self.enqueue_microtask_with_gc_roots(
            VThreadMicrotaskKind::AwaitContinuation,
            gc_roots,
            task,
        )
    }

    pub fn queue_async_callback<T, F>(
        &self,
        async_resource: AsyncResourceHandle,
        task: F,
    ) -> VThreadResult<VThreadTask<T>>
    where
        T: Send + 'static,
        F: FnOnce() -> VThreadResult<T> + Send + 'static,
    {
        self.queue_async_callback_impl(
            async_resource,
            VThreadGcTaskRoots::default(),
            true,
            None,
            None,
            task,
        )
        .map(|(task, _)| task)
    }

    pub fn queue_async_callback_with_gc_roots<T, F>(
        &self,
        async_resource: AsyncResourceHandle,
        gc_roots: VThreadGcTaskRoots,
        task: F,
    ) -> VThreadResult<VThreadTask<T>>
    where
        T: Send + 'static,
        F: FnOnce() -> VThreadResult<T> + Send + 'static,
    {
        self.queue_async_callback_with_gc_roots_recording_depth(async_resource, gc_roots, task)
            .map(|(task, _)| task)
    }

    pub(crate) fn queue_async_callback_with_gc_roots_recording_depth<T, F>(
        &self,
        async_resource: AsyncResourceHandle,
        gc_roots: VThreadGcTaskRoots,
        task: F,
    ) -> VThreadResult<(VThreadTask<T>, usize)>
    where
        T: Send + 'static,
        F: FnOnce() -> VThreadResult<T> + Send + 'static,
    {
        self.queue_async_callback_impl(async_resource, gc_roots, true, None, None, task)
    }

    pub(crate) fn queue_async_callback_with_cancel_hook<T, F, C>(
        &self,
        async_resource: AsyncResourceHandle,
        on_cancel: C,
        task: F,
    ) -> VThreadResult<VThreadTask<T>>
    where
        T: Send + 'static,
        F: FnOnce() -> VThreadResult<T> + Send + 'static,
        C: FnOnce(Option<String>) + Send + 'static,
    {
        self.queue_async_callback_impl(
            async_resource,
            VThreadGcTaskRoots::default(),
            true,
            Some(Box::new(on_cancel)),
            None,
            task,
        )
        .map(|(task, _)| task)
    }

    pub(crate) fn queue_retained_async_callback_with_cancel_hook<T, F, C, A>(
        &self,
        async_resource: AsyncResourceHandle,
        on_cancel: C,
        after_run: A,
        task: F,
    ) -> VThreadResult<VThreadTask<T>>
    where
        T: Send + 'static,
        F: FnOnce() -> VThreadResult<T> + Send + 'static,
        C: FnOnce(Option<String>) + Send + 'static,
        A: FnOnce() + Send + 'static,
    {
        self.queue_async_callback_impl(
            async_resource,
            VThreadGcTaskRoots::default(),
            false,
            Some(Box::new(on_cancel)),
            Some(Box::new(after_run)),
            task,
        )
        .map(|(task, _)| task)
    }

    fn queue_async_callback_impl<T, F>(
        &self,
        async_resource: AsyncResourceHandle,
        gc_roots: VThreadGcTaskRoots,
        destroy_async_resource_on_settle: bool,
        cancel_hook: Option<Box<dyn FnOnce(Option<String>) + Send>>,
        after_run_hook: Option<Box<dyn FnOnce() + Send>>,
        task: F,
    ) -> VThreadResult<(VThreadTask<T>, usize)>
    where
        T: Send + 'static,
        F: FnOnce() -> VThreadResult<T> + Send + 'static,
    {
        let mut state = self
            .inner
            .state
            .lock()
            .expect("vthread state mutex poisoned");
        if matches!(
            state.lifecycle,
            VThreadState::ShuttingDown | VThreadState::Terminated
        ) {
            state.telemetry.rejected_async_callback_submissions += 1;
            return Err(VThreadError::InvalidState {
                requested: "queue_async_callback",
                state: state.lifecycle,
                reason: state
                    .shutdown
                    .as_ref()
                    .and_then(|shutdown| shutdown.reason.clone()),
            });
        }

        let worker_domain = AsyncContextDomain::VThread(self.inner.id);
        let callback_snapshot = async_resource.snapshot();
        if callback_snapshot.home_domain() != worker_domain {
            state.telemetry.rejected_async_callback_submissions += 1;
            return Err(VThreadError::rejected(format!(
                "async callback resource targets {:?}, expected {:?}",
                callback_snapshot.home_domain(),
                worker_domain
            )));
        }

        if !state.worker_live {
            self.inner.spawn_worker_locked(&mut state)?;
        }

        let VThreadGcTaskRoots {
            queue_roots,
            task_handle_roots,
        } = gc_roots;
        let gc_root_record = self
            .inner
            .gc_roots
            .publish_record(VThreadRootKind::AsyncHandle, queue_roots);
        let handle = Arc::new(TaskInner::new(
            Arc::downgrade(&self.inner),
            async_resource,
            gc_root_record,
            QueuedWorkClass::AsyncCallback,
            None,
            task_handle_roots,
            None,
            destroy_async_resource_on_settle,
            cancel_hook,
        ));
        let queued = Box::new(QueuedWorkRecord::new(
            handle.clone(),
            task,
            QueuedWorkClass::AsyncCallback,
            after_run_hook,
        )) as Box<dyn QueuedWork>;
        state.task_queue.push_back(queued);
        let queue_depth = state.task_queue.len();
        state.telemetry.accepted_async_callbacks += 1;
        state.telemetry.max_queue_depth = state.telemetry.max_queue_depth.max(queue_depth);
        self.inner.condvar.notify_one();
        drop(state);

        Ok((VThreadTask { inner: handle }, queue_depth))
    }

    pub fn set_timeout<T, F>(&self, delay: Duration, task: F) -> VThreadResult<VThreadTask<T>>
    where
        T: Send + 'static,
        F: FnOnce() -> VThreadResult<T> + Send + 'static,
    {
        self.set_timeout_with_gc_roots(delay, VThreadGcTaskRoots::default(), task)
    }

    pub fn set_timeout_with_gc_roots<T, F>(
        &self,
        delay: Duration,
        gc_roots: VThreadGcTaskRoots,
        task: F,
    ) -> VThreadResult<VThreadTask<T>>
    where
        T: Send + 'static,
        F: FnOnce() -> VThreadResult<T> + Send + 'static,
    {
        let mut state = self
            .inner
            .state
            .lock()
            .expect("vthread state mutex poisoned");
        if matches!(
            state.lifecycle,
            VThreadState::ShuttingDown | VThreadState::Terminated
        ) {
            state.telemetry.rejected_timer_submissions += 1;
            return Err(VThreadError::InvalidState {
                requested: "set_timeout",
                state: state.lifecycle,
                reason: state
                    .shutdown
                    .as_ref()
                    .and_then(|shutdown| shutdown.reason.clone()),
            });
        }

        if !state.worker_live {
            self.inner.spawn_worker_locked(&mut state)?;
        }

        let timer_id = self.inner.next_timer_id.fetch_add(1, Ordering::Relaxed);
        let timer_order = self.inner.next_timer_order.fetch_add(1, Ordering::Relaxed);
        let async_resource = self.inner.async_context.create_resource(
            AsyncResourceKind::Timer,
            AsyncContextDomain::VThread(self.inner.id),
        );
        let VThreadGcTaskRoots {
            queue_roots,
            task_handle_roots,
        } = gc_roots;
        let gc_root_record = self
            .inner
            .gc_roots
            .publish_record(VThreadRootKind::Timer, queue_roots);
        let handle = Arc::new(TaskInner::new(
            Arc::downgrade(&self.inner),
            async_resource,
            gc_root_record,
            QueuedWorkClass::Timer,
            None,
            task_handle_roots,
            Some(timer_id),
            true,
            None,
        ));
        let queued = Box::new(QueuedWorkRecord::new(
            handle.clone(),
            task,
            QueuedWorkClass::Timer,
            None,
        )) as Box<dyn QueuedWork>;
        state.schedule_timer(timer_id, Instant::now() + delay, timer_order, queued);
        state.telemetry.accepted_timers += 1;
        state.telemetry.max_timer_depth = state
            .telemetry
            .max_timer_depth
            .max(state.scheduled_timers.len());
        self.inner.condvar.notify_all();
        drop(state);

        Ok(VThreadTask { inner: handle })
    }

    pub fn set_interval<F>(&self, delay: Duration, task: F) -> VThreadResult<VThreadInterval>
    where
        F: FnMut() -> VThreadResult<()> + Send + 'static,
    {
        self.set_interval_with_gc_roots(delay, VThreadGcTaskRoots::default(), task)
    }

    pub fn set_interval_with_gc_roots<F>(
        &self,
        delay: Duration,
        gc_roots: VThreadGcTaskRoots,
        task: F,
    ) -> VThreadResult<VThreadInterval>
    where
        F: FnMut() -> VThreadResult<()> + Send + 'static,
    {
        let mut state = self
            .inner
            .state
            .lock()
            .expect("vthread state mutex poisoned");
        if matches!(
            state.lifecycle,
            VThreadState::ShuttingDown | VThreadState::Terminated
        ) {
            state.telemetry.rejected_interval_submissions += 1;
            return Err(VThreadError::InvalidState {
                requested: "set_interval",
                state: state.lifecycle,
                reason: state
                    .shutdown
                    .as_ref()
                    .and_then(|shutdown| shutdown.reason.clone()),
            });
        }

        if !state.worker_live {
            self.inner.spawn_worker_locked(&mut state)?;
        }

        let timer_id = self.inner.next_timer_id.fetch_add(1, Ordering::Relaxed);
        let timer_order = self.inner.next_timer_order.fetch_add(1, Ordering::Relaxed);
        let async_resource = self.inner.async_context.create_resource(
            AsyncResourceKind::Timer,
            AsyncContextDomain::VThread(self.inner.id),
        );
        let VThreadGcTaskRoots {
            queue_roots,
            task_handle_roots,
        } = gc_roots;
        let gc_root_record = self
            .inner
            .gc_roots
            .publish_record(VThreadRootKind::Timer, queue_roots.clone());
        let handle_root_record = (!task_handle_roots.is_empty()).then(|| {
            self.inner
                .gc_roots
                .publish_record(VThreadRootKind::IntervalHandle, task_handle_roots)
        });
        let interval = Arc::new(IntervalInner::new(
            Arc::downgrade(&self.inner),
            async_resource,
            gc_root_record,
            handle_root_record,
            queue_roots,
            delay,
            timer_id,
            Box::new(task),
        ));
        state.schedule_timer(
            timer_id,
            Instant::now() + delay,
            timer_order,
            Box::new(IntervalQueuedWork::new(interval.clone())),
        );
        state.telemetry.accepted_intervals += 1;
        state.telemetry.max_timer_depth = state
            .telemetry
            .max_timer_depth
            .max(state.scheduled_timers.len());
        self.inner.condvar.notify_all();
        drop(state);

        Ok(VThreadInterval { inner: interval })
    }

    pub fn shutdown(&self, request: ShutdownRequest) -> VThreadShutdown {
        let shutdown_reason = request.reason.clone();
        let mut state = self
            .inner
            .state
            .lock()
            .expect("vthread state mutex poisoned");
        match state.lifecycle {
            VThreadState::Terminated => {}
            VThreadState::Cold if !state.worker_live => {
                state.shutdown = Some(ShutdownState::new(request.reason));
                self.inner.transition_to_terminated_locked(&mut state);
            }
            _ => {
                if state.shutdown.is_none() {
                    state.shutdown = Some(ShutdownState::new(request.reason.clone()));
                    state.lifecycle = VThreadState::ShuttingDown;
                    if request.mode == ShutdownMode::CancelPending {
                        self.inner.cancel_pending_locked(&mut state);
                        self.inner
                            .request_interruption_locked(&mut state, request.reason.clone());
                    }
                }
                self.inner.condvar.notify_all();
            }
        }
        drop(state);
        self.inner.notify_shutdown_observers(shutdown_reason);
        VThreadShutdown {
            inner: self.inner.clone(),
        }
    }

    fn enqueue_microtask_with_gc_roots<T, F, I>(
        &self,
        kind: VThreadMicrotaskKind,
        gc_roots: I,
        task: F,
    ) -> VThreadResult<VThreadTask<T>>
    where
        T: Send + 'static,
        F: FnOnce() -> VThreadResult<T> + Send + 'static,
        I: IntoIterator<Item = GcRootValue>,
    {
        let mut state = self
            .inner
            .state
            .lock()
            .expect("vthread state mutex poisoned");
        if state.lifecycle == VThreadState::Terminated {
            state.telemetry.rejected_microtask_submissions += 1;
            return Err(VThreadError::InvalidState {
                requested: kind.requested_operation(),
                state: state.lifecycle,
                reason: state
                    .shutdown
                    .as_ref()
                    .and_then(|shutdown| shutdown.reason.clone()),
            });
        }

        if !state.worker_live {
            self.inner.spawn_worker_locked(&mut state)?;
        }

        let async_resource = self.inner.async_context.create_resource(
            kind.async_resource_kind(),
            AsyncContextDomain::VThread(self.inner.id),
        );
        let gc_root_record = self
            .inner
            .gc_roots
            .publish_record(kind.root_kind(), gc_roots);
        let handle = Arc::new(TaskInner::new(
            Arc::downgrade(&self.inner),
            async_resource,
            gc_root_record,
            QueuedWorkClass::Microtask,
            None,
            Vec::new(),
            None,
            true,
            None,
        ));
        let queued = Box::new(QueuedWorkRecord::new(
            handle.clone(),
            task,
            QueuedWorkClass::Microtask,
            None,
        )) as Box<dyn QueuedWork>;
        state.microtask_queue.push_back(queued);
        state.telemetry.accepted_microtasks += 1;
        state.telemetry.max_microtask_depth = state
            .telemetry
            .max_microtask_depth
            .max(state.microtask_queue.len());
        self.inner.condvar.notify_one();
        drop(state);

        Ok(VThreadTask { inner: handle })
    }
}

impl Drop for VThread {
    fn drop(&mut self) {
        if Arc::strong_count(&self.inner) == 1 {
            let _ = self.shutdown(ShutdownRequest::cancel_pending().with_reason("vthread dropped"));
        }
    }
}

pub struct VThreadShutdown {
    inner: Arc<VThreadInner>,
}

impl VThreadShutdown {
    pub fn wait(self) {
        let mut state = self
            .inner
            .state
            .lock()
            .expect("vthread state mutex poisoned");
        while state.lifecycle != VThreadState::Terminated {
            state = self
                .inner
                .condvar
                .wait(state)
                .expect("vthread state mutex poisoned while waiting for shutdown");
        }
    }
}

impl Future for VThreadShutdown {
    type Output = ();

    fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
        let mut state = self
            .inner
            .state
            .lock()
            .expect("vthread state mutex poisoned");
        if state.lifecycle == VThreadState::Terminated {
            Poll::Ready(())
        } else {
            push_waker(&mut state.shutdown_wakers, cx.waker());
            Poll::Pending
        }
    }
}

pub struct VThreadTask<T> {
    inner: Arc<TaskInner<T>>,
}

impl<T> VThreadTask<T> {
    pub fn state(&self) -> VThreadTaskState {
        self.inner.state()
    }

    pub fn owner_id(&self) -> Option<usize> {
        self.inner.vthread.upgrade().map(|inner| inner.id)
    }

    pub fn cancel(&self, reason: Option<String>) -> bool {
        if self.inner.cancel(reason) {
            if let Some(vthread) = self.inner.vthread.upgrade() {
                if let Some(timer_id) = self.inner.pending_timer_id {
                    vthread.remove_pending_timer(timer_id);
                }
                vthread.record_cancelled_work(self.inner.work_class);
                vthread.condvar.notify_all();
            }
            true
        } else {
            false
        }
    }

    pub fn join(self) -> VThreadResult<T> {
        self.inner.wait_for_result()
    }
}

impl<T> Future for VThreadTask<T> {
    type Output = VThreadResult<T>;

    fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
        self.inner.poll_result(cx)
    }
}

pub struct VThreadInterval {
    inner: Arc<IntervalInner>,
}

impl Clone for VThreadInterval {
    fn clone(&self) -> Self {
        Self {
            inner: self.inner.clone(),
        }
    }
}

impl VThreadInterval {
    pub fn state(&self) -> VThreadTaskState {
        self.inner.state()
    }

    pub fn fire_count(&self) -> usize {
        self.inner.fire_count()
    }

    pub fn vthread_id(&self) -> Option<usize> {
        self.inner.vthread.upgrade().map(|inner| inner.id)
    }

    pub fn clear(&self, reason: Option<String>) -> bool {
        let clear_outcome = self.inner.clear(reason);
        if !clear_outcome.cleared {
            return false;
        }

        if let Some(vthread) = self.inner.vthread.upgrade() {
            if clear_outcome.remove_pending_timer {
                vthread.remove_pending_timer(self.inner.timer_id);
            }
            if clear_outcome.record_cancelled {
                vthread.record_cancelled_work(QueuedWorkClass::Interval);
            }
            vthread.condvar.notify_all();
        }
        true
    }

    pub fn wait(self) -> VThreadResult<()> {
        self.inner.wait_for_result()
    }
}

impl Drop for VThreadInterval {
    fn drop(&mut self) {
        if Arc::strong_count(&self.inner) == 1 {
            let _ = self.clear(Some("interval handle dropped".to_string()));
        }
    }
}

#[derive(Clone)]
pub struct VThreadMailbox<T>
where
    T: Send + 'static,
{
    inner: Arc<VThreadMailboxInner<T>>,
}

impl<T> VThreadMailbox<T>
where
    T: Send + 'static,
{
    pub fn new(owner: VThread) -> Self {
        let inner = Arc::new(VThreadMailboxInner {
            id: next_mailbox_id(),
            owner: Arc::downgrade(&owner.inner),
            owner_id: owner.id(),
            owner_name: owner.name(),
            state: Mutex::new(VThreadMailboxState::default()),
        });
        let observer: Arc<dyn VThreadShutdownObserver> = inner.clone();
        owner
            .inner
            .register_shutdown_observer(Arc::downgrade(&observer));
        Self { inner }
    }

    pub fn owner_id(&self) -> usize {
        self.inner.owner_id
    }

    pub fn snapshot(&self) -> VThreadMailboxSnapshot {
        let state = self
            .inner
            .state
            .lock()
            .expect("vthread mailbox state mutex poisoned");
        let now = Instant::now();
        VThreadMailboxSnapshot {
            resource_id: self.inner.id,
            owner_id: self.inner.owner_id,
            owner_name: self.inner.owner_name.clone(),
            closed_reason: state.closed_reason.clone(),
            buffered_messages: state.buffered_messages.len(),
            pending_receives: state.pending_receives.len(),
            pending_receive_waiters: state
                .pending_receives
                .iter()
                .map(|pending_receive| pending_receive.waiter_snapshot(now))
                .collect(),
            telemetry: state.telemetry,
        }
    }

    pub fn telemetry(&self) -> VThreadMailboxTelemetry {
        self.snapshot().telemetry
    }

    pub fn send(&self, message: T) -> VThreadResult<()> {
        self.send_with_gc_roots(message, [])
    }

    pub fn send_with_gc_roots<I>(&self, message: T, queue_roots: I) -> VThreadResult<()>
    where
        I: IntoIterator<Item = GcRootValue>,
    {
        let owner = self
            .inner
            .owner
            .upgrade()
            .ok_or_else(|| VThreadError::rejected("mailbox owner is no longer available"))?;
        let queue_roots = queue_roots.into_iter().collect::<Vec<_>>();
        let pending_receiver = {
            let mut state = self
                .inner
                .state
                .lock()
                .expect("vthread mailbox state mutex poisoned");
            if let Some(reason) = state.closed_reason.clone() {
                state.telemetry.rejected_sends += 1;
                return Err(VThreadError::rejected(if reason.is_empty() {
                    "mailbox is closed".to_string()
                } else {
                    format!("mailbox is closed: {reason}")
                }));
            }

            state.telemetry.sent_messages += 1;
            if let Some(pending_receiver) = state.pending_receives.pop_front() {
                pending_receiver
            } else {
                let gc_root_record = owner
                    .gc_roots
                    .publish_record(VThreadRootKind::MailboxMessage, queue_roots.clone());
                state.buffered_messages.push_back(BufferedMailboxMessage {
                    message,
                    queue_roots,
                    gc_root_record,
                });
                state.telemetry.max_buffered_messages = state
                    .telemetry
                    .max_buffered_messages
                    .max(state.buffered_messages.len());
                return Ok(());
            }
        };

        pending_receiver.schedule(MailboxDelivery {
            message,
            queue_roots,
            buffered_root_record: None,
        })?;

        let mut state = self
            .inner
            .state
            .lock()
            .expect("vthread mailbox state mutex poisoned");
        state.telemetry.delivered_messages += 1;
        Ok(())
    }

    pub fn receive(&self) -> VThreadResult<VThreadTask<T>> {
        self.receive_map(|message| Ok::<_, VThreadError>(message))
    }

    pub fn receive_with_gc_roots<I>(&self, task_handle_roots: I) -> VThreadResult<VThreadTask<T>>
    where
        I: IntoIterator<Item = GcRootValue>,
    {
        self.receive_map_with_gc_roots(task_handle_roots, |message| Ok::<_, VThreadError>(message))
    }

    pub fn receive_map<R, F>(&self, handler: F) -> VThreadResult<VThreadTask<R>>
    where
        R: Send + 'static,
        F: FnOnce(T) -> VThreadResult<R> + Send + 'static,
    {
        self.receive_map_with_gc_roots([], handler)
    }

    pub fn receive_map_with_gc_roots<R, F, I>(
        &self,
        task_handle_roots: I,
        handler: F,
    ) -> VThreadResult<VThreadTask<R>>
    where
        R: Send + 'static,
        F: FnOnce(T) -> VThreadResult<R> + Send + 'static,
        I: IntoIterator<Item = GcRootValue>,
    {
        let owner = self
            .inner
            .owner
            .upgrade()
            .ok_or_else(|| VThreadError::rejected("mailbox owner is no longer available"))?;
        let async_resource = owner.async_context.create_resource(
            AsyncResourceKind::MailboxReceive,
            AsyncContextDomain::VThread(owner.id),
        );
        let gc_root_record = owner.gc_roots.publish_record(
            VThreadRootKind::PendingTask,
            std::iter::empty::<GcRootValue>(),
        );
        let handle = Arc::new(TaskInner::new(
            Arc::downgrade(&owner),
            async_resource,
            gc_root_record,
            QueuedWorkClass::MailboxReceive,
            Some(VThreadRootKind::RunningTask),
            task_handle_roots.into_iter().collect(),
            None,
            true,
            None,
        ));
        let mut handler = Some(handler);

        let buffered_message = {
            let mut state = self
                .inner
                .state
                .lock()
                .expect("vthread mailbox state mutex poisoned");
            if let Some(message) = state.buffered_messages.pop_front() {
                message
            } else if let Some(reason) = state.closed_reason.clone() {
                state.telemetry.rejected_receives += 1;
                drop(state);
                handle
                    .gc_root_record
                    .retire()
                    .expect("rejected mailbox receive roots should retire");
                handle.async_resource.destroy();
                return Err(VThreadError::rejected(if reason.is_empty() {
                    "mailbox is closed".to_string()
                } else {
                    format!("mailbox is closed: {reason}")
                }));
            } else {
                state
                    .pending_receives
                    .push_back(Box::new(PendingMailboxReceiveRecord::new(
                        Arc::downgrade(&owner),
                        owner.id,
                        owner.name.clone(),
                        handle.clone(),
                        handler
                            .take()
                            .expect("mailbox receive handler should be available"),
                    )));
                state.telemetry.max_pending_receives = state
                    .telemetry
                    .max_pending_receives
                    .max(state.pending_receives.len());
                return Ok(VThreadTask { inner: handle });
            }
        };

        Box::new(PendingMailboxReceiveRecord::new(
            Arc::downgrade(&owner),
            owner.id,
            owner.name.clone(),
            handle.clone(),
            handler
                .take()
                .expect("mailbox receive handler should be available"),
        ))
        .schedule(MailboxDelivery::from_buffered(buffered_message))?;

        let mut state = self
            .inner
            .state
            .lock()
            .expect("vthread mailbox state mutex poisoned");
        state.telemetry.delivered_messages += 1;
        Ok(VThreadTask { inner: handle })
    }

    pub fn close(&self, reason: Option<String>) -> bool {
        self.inner.close_internal(reason, false)
    }
}

impl<T> Drop for VThreadMailbox<T>
where
    T: Send + 'static,
{
    fn drop(&mut self) {
        if Arc::strong_count(&self.inner) == 1 {
            let _ = self
                .inner
                .close_internal(Some("mailbox dropped".to_string()), true);
        }
    }
}

impl<T> VThreadMailbox<VThreadImmutable<T>>
where
    T: Clone + Send + 'static,
{
    pub fn send_immutable_copy(&self, value: &T) -> VThreadResult<()> {
        self.send(VThreadImmutable::from_copy(value))
    }

    pub fn send_immutable_copy_with_gc_roots<I>(
        &self,
        value: &T,
        queue_roots: I,
    ) -> VThreadResult<()>
    where
        I: IntoIterator<Item = GcRootValue>,
    {
        self.send_with_gc_roots(VThreadImmutable::from_copy(value), queue_roots)
    }
}

struct VThreadMailboxInner<T>
where
    T: Send + 'static,
{
    id: usize,
    owner: Weak<VThreadInner>,
    owner_id: usize,
    owner_name: Option<String>,
    state: Mutex<VThreadMailboxState<T>>,
}

impl<T> VThreadMailboxInner<T>
where
    T: Send + 'static,
{
    fn close_internal(&self, reason: Option<String>, drop_buffered_messages: bool) -> bool {
        let (pending_receives, buffered_messages, newly_closed) = {
            let mut state = self
                .state
                .lock()
                .expect("vthread mailbox state mutex poisoned");
            let newly_closed = state.closed_reason.is_none();
            if newly_closed {
                state.closed_reason = reason.clone();
            }
            let pending_receives = state.pending_receives.drain(..).collect::<Vec<_>>();
            if !pending_receives.is_empty() {
                state.telemetry.cancelled_receives += pending_receives.len();
            }
            let buffered_messages = if drop_buffered_messages {
                state.buffered_messages.drain(..).collect::<Vec<_>>()
            } else {
                Vec::new()
            };
            (pending_receives, buffered_messages, newly_closed)
        };

        for pending_receive in pending_receives {
            pending_receive.cancel(reason.clone());
        }
        for buffered_message in buffered_messages {
            buffered_message
                .gc_root_record
                .retire()
                .expect("dropped mailbox message roots should retire");
        }
        newly_closed
    }
}

impl<T> VThreadShutdownObserver for VThreadMailboxInner<T>
where
    T: Send + 'static,
{
    fn owner_shutting_down(&self, reason: Option<String>) {
        let _ = self.close_internal(reason, true);
    }
}

struct VThreadMailboxState<T>
where
    T: Send + 'static,
{
    closed_reason: Option<String>,
    buffered_messages: VecDeque<BufferedMailboxMessage<T>>,
    pending_receives: VecDeque<Box<dyn PendingMailboxReceive<T>>>,
    telemetry: VThreadMailboxTelemetry,
}

impl<T> Default for VThreadMailboxState<T>
where
    T: Send + 'static,
{
    fn default() -> Self {
        Self {
            closed_reason: None,
            buffered_messages: VecDeque::new(),
            pending_receives: VecDeque::new(),
            telemetry: VThreadMailboxTelemetry::default(),
        }
    }
}

struct BufferedMailboxMessage<T> {
    message: T,
    queue_roots: Vec<GcRootValue>,
    gc_root_record: PublishedVThreadRootRecord,
}

struct MailboxDelivery<T> {
    message: T,
    queue_roots: Vec<GcRootValue>,
    buffered_root_record: Option<PublishedVThreadRootRecord>,
}

impl<T> MailboxDelivery<T> {
    fn from_buffered(message: BufferedMailboxMessage<T>) -> Self {
        Self {
            message: message.message,
            queue_roots: message.queue_roots,
            buffered_root_record: Some(message.gc_root_record),
        }
    }
}

trait PendingMailboxReceive<T>: Send {
    fn cancel(self: Box<Self>, reason: Option<String>);
    fn schedule(self: Box<Self>, delivery: MailboxDelivery<T>) -> VThreadResult<()>;
    fn waiter_snapshot(&self, now: Instant) -> VThreadMailboxReceiveWaiterSnapshot;
}

struct PendingMailboxReceiveRecord<T, R, F>
where
    T: Send + 'static,
    R: Send + 'static,
    F: FnOnce(T) -> VThreadResult<R> + Send + 'static,
{
    owner: Weak<VThreadInner>,
    owner_id: usize,
    owner_name: Option<String>,
    handle: Arc<TaskInner<R>>,
    handler: Mutex<Option<F>>,
    waiting_since: Instant,
    _message: PhantomData<fn(T)>,
}

impl<T, R, F> PendingMailboxReceiveRecord<T, R, F>
where
    T: Send + 'static,
    R: Send + 'static,
    F: FnOnce(T) -> VThreadResult<R> + Send + 'static,
{
    fn new(
        owner: Weak<VThreadInner>,
        owner_id: usize,
        owner_name: Option<String>,
        handle: Arc<TaskInner<R>>,
        handler: F,
    ) -> Self {
        Self {
            owner,
            owner_id,
            owner_name,
            handle,
            handler: Mutex::new(Some(handler)),
            waiting_since: Instant::now(),
            _message: PhantomData,
        }
    }
}

impl<T, R, F> PendingMailboxReceive<T> for PendingMailboxReceiveRecord<T, R, F>
where
    T: Send + 'static,
    R: Send + 'static,
    F: FnOnce(T) -> VThreadResult<R> + Send + 'static,
{
    fn cancel(self: Box<Self>, reason: Option<String>) {
        if self.handle.cancel(reason) {
            if let Some(owner) = self.owner.upgrade() {
                owner.record_cancelled_work(QueuedWorkClass::MailboxReceive);
                owner.condvar.notify_all();
            }
        }
    }

    fn schedule(self: Box<Self>, delivery: MailboxDelivery<T>) -> VThreadResult<()> {
        let MailboxDelivery {
            message,
            queue_roots,
            buffered_root_record,
        } = delivery;
        let Some(owner) = self.owner.upgrade() else {
            if let Some(buffered_root_record) = buffered_root_record {
                buffered_root_record
                    .retire()
                    .expect("orphaned buffered mailbox roots should retire");
            }
            self.handle
                .gc_root_record
                .retire()
                .expect("orphaned mailbox receive roots should retire");
            self.handle.async_resource.destroy();
            return Err(VThreadError::rejected(
                "mailbox owner is no longer available",
            ));
        };

        self.handle
            .gc_root_record
            .transition_with_roots(VThreadRootKind::PendingTask, queue_roots)
            .expect("mailbox delivery roots should transition into the task queue");
        if let Some(buffered_root_record) = buffered_root_record {
            buffered_root_record
                .retire()
                .expect("buffered mailbox roots should retire once delivery is queued");
        }

        let mut state = owner.state.lock().expect("vthread state mutex poisoned");
        if matches!(
            state.lifecycle,
            VThreadState::ShuttingDown | VThreadState::Terminated
        ) {
            let lifecycle = state.lifecycle;
            let reason = state
                .shutdown
                .as_ref()
                .and_then(|shutdown| shutdown.reason.clone());
            drop(state);
            if self.handle.cancel(reason.clone()) {
                owner.record_cancelled_work(QueuedWorkClass::MailboxReceive);
                owner.condvar.notify_all();
            }
            return Err(VThreadError::InvalidState {
                requested: "mailbox_receive",
                state: lifecycle,
                reason,
            });
        }

        if !state.worker_live {
            owner.spawn_worker_locked(&mut state)?;
        }
        let queued = Box::new(QueuedMailboxReceiveWork::new(
            self.handle.clone(),
            message,
            self.handler
                .lock()
                .expect("mailbox receive handler mutex poisoned")
                .take()
                .expect("mailbox receive handler should exist until delivery"),
        )) as Box<dyn QueuedWork>;
        state.task_queue.push_back(queued);
        state.telemetry.accepted_mailbox_receives += 1;
        state.telemetry.max_queue_depth =
            state.telemetry.max_queue_depth.max(state.task_queue.len());
        owner.condvar.notify_one();
        drop(state);
        Ok(())
    }

    fn waiter_snapshot(&self, now: Instant) -> VThreadMailboxReceiveWaiterSnapshot {
        VThreadMailboxReceiveWaiterSnapshot {
            vthread_id: self.owner_id,
            vthread_name: self.owner_name.clone(),
            work_class: QueuedWorkClass::MailboxReceive.label(),
            waiting_for: now.saturating_duration_since(self.waiting_since),
        }
    }
}

struct VThreadSharedState {
    lifecycle: VThreadState,
    worker_live: bool,
    task_queue: VecDeque<Box<dyn QueuedWork>>,
    microtask_queue: VecDeque<Box<dyn QueuedWork>>,
    scheduled_timers: BTreeMap<u64, PendingTimer>,
    timer_heap: BinaryHeap<PendingTimerKey>,
    next_ready_turn: ReadyWorkTurn,
    shutdown: Option<ShutdownState>,
    shutdown_wakers: Vec<Waker>,
    telemetry: VThreadTelemetry,
    current_work_class: Option<QueuedWorkClass>,
    current_work_started_at: Option<Instant>,
    current_run_id: Option<u64>,
    next_run_id: u64,
    interruption: Option<InterruptionRequest>,
    parked_since: Option<Instant>,
    last_progress_at: Instant,
}

impl Default for VThreadSharedState {
    fn default() -> Self {
        Self {
            lifecycle: VThreadState::Cold,
            worker_live: false,
            task_queue: VecDeque::new(),
            microtask_queue: VecDeque::new(),
            scheduled_timers: BTreeMap::new(),
            timer_heap: BinaryHeap::new(),
            next_ready_turn: ReadyWorkTurn::TaskQueue,
            shutdown: None,
            shutdown_wakers: Vec::new(),
            telemetry: VThreadTelemetry::default(),
            current_work_class: None,
            current_work_started_at: None,
            current_run_id: None,
            next_run_id: 1,
            interruption: None,
            parked_since: None,
            last_progress_at: Instant::now(),
        }
    }
}

#[derive(Clone, Debug)]
struct InterruptionRequest {
    run_id: u64,
    reason: Option<String>,
}

impl VThreadSharedState {
    fn schedule_timer(
        &mut self,
        timer_id: u64,
        deadline: Instant,
        order: u64,
        queued: Box<dyn QueuedWork>,
    ) {
        self.scheduled_timers.insert(
            timer_id,
            PendingTimer {
                deadline,
                order,
                queued,
            },
        );
        self.timer_heap.push(PendingTimerKey {
            deadline,
            order,
            timer_id,
        });
    }

    fn next_timer_deadline(&mut self) -> Option<Instant> {
        loop {
            let candidate = self.timer_heap.peek().copied()?;
            let Some(timer) = self.scheduled_timers.get(&candidate.timer_id) else {
                self.timer_heap.pop();
                continue;
            };
            if timer.deadline != candidate.deadline || timer.order != candidate.order {
                self.timer_heap.pop();
                continue;
            }
            return Some(timer.deadline);
        }
    }

    fn take_due_timer(&mut self, now: Instant) -> Option<Box<dyn QueuedWork>> {
        let deadline = self.next_timer_deadline()?;
        if deadline > now {
            return None;
        }
        let ready = self
            .timer_heap
            .pop()
            .expect("timer heap should track the ready timer");
        self.scheduled_timers
            .remove(&ready.timer_id)
            .map(|timer| timer.queued)
    }

    fn take_next_ready_work(&mut self, now: Instant) -> Option<Box<dyn QueuedWork>> {
        let has_queued_task = !self.task_queue.is_empty();
        let has_due_timer = self
            .next_timer_deadline()
            .is_some_and(|deadline| deadline <= now);
        match (has_queued_task, has_due_timer) {
            (true, true) => {
                // Once both sources are ready, alternate turns so a deep task backlog cannot
                // indefinitely bypass due timers, while FIFO/deadline ordering stays intact
                // within each individual source.
                match self.next_ready_turn {
                    ReadyWorkTurn::TaskQueue => self.take_next_task_turn(),
                    ReadyWorkTurn::Timer => self
                        .take_next_timer_turn(now)
                        .or_else(|| self.take_next_task_turn()),
                }
            }
            (true, false) => self.take_next_task_turn(),
            (false, true) => self.take_next_timer_turn(now),
            (false, false) => None,
        }
    }

    fn take_next_task_turn(&mut self) -> Option<Box<dyn QueuedWork>> {
        let task = self.task_queue.pop_front()?;
        self.next_ready_turn = ReadyWorkTurn::Timer;
        Some(task)
    }

    fn take_next_timer_turn(&mut self, now: Instant) -> Option<Box<dyn QueuedWork>> {
        let timer = self.take_due_timer(now)?;
        self.next_ready_turn = ReadyWorkTurn::TaskQueue;
        Some(timer)
    }
}

#[derive(Clone, Debug)]
struct ShutdownState {
    reason: Option<String>,
}

impl ShutdownState {
    fn new(reason: Option<String>) -> Self {
        Self { reason }
    }
}

pub(crate) trait VThreadShutdownObserver: Send + Sync {
    fn owner_shutting_down(&self, reason: Option<String>);
}

struct VThreadInner {
    id: usize,
    name: Option<String>,
    async_context: AsyncContextRuntime,
    gc_roots: VThreadRootRegistry,
    next_timer_id: AtomicU64,
    next_timer_order: AtomicU64,
    state: Mutex<VThreadSharedState>,
    condvar: Condvar,
    shutdown_observers: Mutex<Vec<Weak<dyn VThreadShutdownObserver>>>,
}

impl VThreadInner {
    fn spawn_worker_locked(self: &Arc<Self>, state: &mut VThreadSharedState) -> VThreadResult<()> {
        let thread_name = self
            .name
            .clone()
            .unwrap_or_else(|| format!("ts4-vthread-{}", self.id));
        let inner = self.clone();
        thread::Builder::new()
            .name(thread_name)
            .spawn(move || worker_loop(inner))
            .map_err(|error| {
                VThreadError::rejected(format!("failed to spawn vthread worker: {error}"))
            })?;
        state.worker_live = true;
        if state.lifecycle == VThreadState::Cold {
            state.lifecycle = VThreadState::Idle;
        }
        Ok(())
    }

    fn register_shutdown_observer(&self, observer: Weak<dyn VThreadShutdownObserver>) {
        let mut observers = self
            .shutdown_observers
            .lock()
            .expect("vthread shutdown observers mutex poisoned");
        observers.push(observer);
    }

    fn notify_shutdown_observers(&self, reason: Option<String>) {
        let observers = {
            let mut observers = self
                .shutdown_observers
                .lock()
                .expect("vthread shutdown observers mutex poisoned");
            let mut live = Vec::with_capacity(observers.len());
            observers.retain(|observer| {
                if let Some(observer) = observer.upgrade() {
                    live.push(observer);
                    true
                } else {
                    false
                }
            });
            live
        };
        for observer in observers {
            observer.owner_shutting_down(reason.clone());
        }
    }

    fn cancel_pending_locked(&self, state: &mut VThreadSharedState) {
        let reason = state
            .shutdown
            .as_ref()
            .and_then(|shutdown| shutdown.reason.clone());
        let queued_tasks = state.task_queue.drain(..).collect::<Vec<_>>();
        for queued in queued_tasks {
            if queued.cancel_pending(reason.clone()) {
                self.record_cancelled_work_locked(state, queued.work_class());
            }
        }
        for (_, timer) in std::mem::take(&mut state.scheduled_timers) {
            if timer.queued.cancel_pending(reason.clone()) {
                self.record_cancelled_work_locked(state, timer.queued.work_class());
            }
        }
        state.timer_heap.clear();
    }

    fn request_interruption_locked(
        &self,
        state: &mut VThreadSharedState,
        reason: Option<String>,
    ) -> bool {
        let Some(run_id) = state.current_run_id else {
            return false;
        };
        if state
            .interruption
            .as_ref()
            .is_some_and(|interruption| interruption.run_id == run_id)
        {
            return false;
        }
        state.interruption = Some(InterruptionRequest { run_id, reason });
        true
    }

    fn check_interruption(&self, run_id: u64) -> VThreadResult<()> {
        let state = self.state.lock().expect("vthread state mutex poisoned");
        if let Some(interruption) = &state.interruption {
            if interruption.run_id == run_id {
                return Err(VThreadError::Cancelled {
                    reason: interruption.reason.clone(),
                });
            }
        }
        Ok(())
    }

    fn record_work_outcome(&self, work_class: QueuedWorkClass, outcome: VThreadTaskState) {
        let mut state = self.state.lock().expect("vthread state mutex poisoned");
        match outcome {
            VThreadTaskState::Fulfilled => match work_class {
                QueuedWorkClass::Task => state.telemetry.fulfilled_tasks += 1,
                QueuedWorkClass::AsyncCallback => state.telemetry.fulfilled_async_callbacks += 1,
                QueuedWorkClass::MailboxReceive => state.telemetry.fulfilled_mailbox_receives += 1,
                QueuedWorkClass::Microtask => state.telemetry.fulfilled_microtasks += 1,
                QueuedWorkClass::Timer => state.telemetry.fulfilled_timers += 1,
                QueuedWorkClass::Interval => state.telemetry.fired_interval_callbacks += 1,
            },
            VThreadTaskState::Rejected => match work_class {
                QueuedWorkClass::Task => state.telemetry.rejected_tasks += 1,
                QueuedWorkClass::AsyncCallback => state.telemetry.rejected_async_callbacks += 1,
                QueuedWorkClass::MailboxReceive => state.telemetry.rejected_mailbox_receives += 1,
                QueuedWorkClass::Microtask => state.telemetry.rejected_microtasks += 1,
                QueuedWorkClass::Timer => state.telemetry.rejected_timers += 1,
                QueuedWorkClass::Interval => state.telemetry.rejected_intervals += 1,
            },
            VThreadTaskState::Cancelled => match work_class {
                QueuedWorkClass::Task => state.telemetry.cancelled_tasks += 1,
                QueuedWorkClass::AsyncCallback => state.telemetry.cancelled_async_callbacks += 1,
                QueuedWorkClass::MailboxReceive => state.telemetry.cancelled_mailbox_receives += 1,
                QueuedWorkClass::Microtask => state.telemetry.cancelled_microtasks += 1,
                QueuedWorkClass::Timer => state.telemetry.cancelled_timers += 1,
                QueuedWorkClass::Interval => state.telemetry.cancelled_intervals += 1,
            },
            VThreadTaskState::Pending | VThreadTaskState::Running => {}
        }
        if state.lifecycle != VThreadState::ShuttingDown {
            state.lifecycle = VThreadState::Idle;
        }
        state.current_work_class = None;
        state.current_work_started_at = None;
        state.current_run_id = None;
        state.interruption = None;
        state.parked_since = None;
        state.last_progress_at = Instant::now();
        self.condvar.notify_all();
    }

    fn record_cancelled_work(&self, work_class: QueuedWorkClass) {
        let mut state = self.state.lock().expect("vthread state mutex poisoned");
        self.record_cancelled_work_locked(&mut state, work_class);
    }

    fn record_running_work(&self, work_class: QueuedWorkClass) -> u64 {
        let mut state = self.state.lock().expect("vthread state mutex poisoned");
        let run_id = state.next_run_id;
        state.next_run_id += 1;
        if state.lifecycle != VThreadState::Terminated {
            state.lifecycle = VThreadState::Running;
            state.current_work_class = Some(work_class);
            state.current_work_started_at = Some(Instant::now());
            state.current_run_id = Some(run_id);
            state.interruption = None;
            state.parked_since = None;
            state.last_progress_at = Instant::now();
        }
        run_id
    }

    fn transition_to_terminated_locked(&self, state: &mut VThreadSharedState) {
        state.lifecycle = VThreadState::Terminated;
        state.worker_live = false;
        state.current_work_class = None;
        state.current_work_started_at = None;
        state.current_run_id = None;
        state.interruption = None;
        state.parked_since = None;
        state.last_progress_at = Instant::now();
        wake_all(&mut state.shutdown_wakers);
        self.condvar.notify_all();
    }

    fn record_cancelled_work_locked(
        &self,
        state: &mut VThreadSharedState,
        work_class: QueuedWorkClass,
    ) {
        match work_class {
            QueuedWorkClass::Task => state.telemetry.cancelled_tasks += 1,
            QueuedWorkClass::AsyncCallback => state.telemetry.cancelled_async_callbacks += 1,
            QueuedWorkClass::MailboxReceive => state.telemetry.cancelled_mailbox_receives += 1,
            QueuedWorkClass::Microtask => state.telemetry.cancelled_microtasks += 1,
            QueuedWorkClass::Timer => state.telemetry.cancelled_timers += 1,
            QueuedWorkClass::Interval => state.telemetry.cancelled_intervals += 1,
        }
    }

    fn remove_pending_timer(&self, timer_id: u64) {
        let mut state = self.state.lock().expect("vthread state mutex poisoned");
        if state.scheduled_timers.remove(&timer_id).is_some() {
            self.condvar.notify_all();
        }
    }
}

fn worker_loop(inner: Arc<VThreadInner>) {
    loop {
        let queued = {
            let mut state = inner.state.lock().expect("vthread state mutex poisoned");
            loop {
                if state.shutdown.is_some()
                    && state.task_queue.is_empty()
                    && state.microtask_queue.is_empty()
                    && state.scheduled_timers.is_empty()
                {
                    inner.transition_to_terminated_locked(&mut state);
                    return;
                }

                if let Some(task) = state.microtask_queue.pop_front() {
                    break task;
                }

                if let Some(queued) = state.take_next_ready_work(Instant::now()) {
                    break queued;
                }

                state.lifecycle = if state.shutdown.is_some() {
                    VThreadState::ShuttingDown
                } else {
                    VThreadState::Idle
                };
                if state.parked_since.is_none() {
                    state.parked_since = Some(Instant::now());
                }
                state.telemetry.worker_park_count += 1;
                if let Some(deadline) = state.next_timer_deadline() {
                    let wait_for = deadline.saturating_duration_since(Instant::now());
                    let (next_state, _) = inner
                        .condvar
                        .wait_timeout(state, wait_for)
                        .expect("vthread state mutex poisoned while worker parked");
                    state = next_state;
                } else {
                    state = inner
                        .condvar
                        .wait(state)
                        .expect("vthread state mutex poisoned while worker parked");
                }
                state.parked_since = None;
                state.last_progress_at = Instant::now();
                state.telemetry.worker_wake_count += 1;
            }
        };
        let work_class = queued.work_class();
        with_current_vthread_execution(&inner, work_class, || queued.run(&inner));
    }
}

fn with_current_vthread_execution<R>(
    inner: &Arc<VThreadInner>,
    work_class: QueuedWorkClass,
    callback: impl FnOnce() -> R,
) -> R {
    let execution = CurrentVThreadExecution {
        vthread_id: inner.id,
        vthread_name: inner.name.clone(),
        work_class: work_class.label(),
    };
    CURRENT_VTHREAD_EXECUTION.with(|current| {
        let previous = current.replace(Some(execution));
        let result = callback();
        current.replace(previous);
        result
    })
}

fn with_current_vthread_interruption<R>(
    inner: &Arc<VThreadInner>,
    run_id: u64,
    callback: impl FnOnce() -> R,
) -> R {
    let checkpoint = VThreadInterruptionCheckpoint {
        owner: Arc::downgrade(inner),
        run_id,
    };
    CURRENT_VTHREAD_INTERRUPTION.with(|current| {
        let previous = current.replace(Some(checkpoint));
        let result = callback();
        current.replace(previous);
        result
    })
}

trait QueuedWork: Send {
    fn cancel_pending(&self, reason: Option<String>) -> bool;
    fn work_class(&self) -> QueuedWorkClass;
    fn queued_for(&self, now: Instant) -> Duration;
    fn run(self: Box<Self>, vthread: &Arc<VThreadInner>);
}

struct QueuedWorkRecord<T, F>
where
    T: Send + 'static,
    F: FnOnce() -> VThreadResult<T> + Send + 'static,
{
    handle: Arc<TaskInner<T>>,
    work_class: QueuedWorkClass,
    enqueued_at: Instant,
    task: Mutex<Option<F>>,
    after_run_hook: Mutex<Option<Box<dyn FnOnce() + Send>>>,
}

impl<T, F> QueuedWorkRecord<T, F>
where
    T: Send + 'static,
    F: FnOnce() -> VThreadResult<T> + Send + 'static,
{
    fn new(
        handle: Arc<TaskInner<T>>,
        task: F,
        work_class: QueuedWorkClass,
        after_run_hook: Option<Box<dyn FnOnce() + Send>>,
    ) -> Self {
        Self {
            handle,
            work_class,
            enqueued_at: Instant::now(),
            task: Mutex::new(Some(task)),
            after_run_hook: Mutex::new(after_run_hook),
        }
    }
}

impl<T, F> QueuedWork for QueuedWorkRecord<T, F>
where
    T: Send + 'static,
    F: FnOnce() -> VThreadResult<T> + Send + 'static,
{
    fn cancel_pending(&self, reason: Option<String>) -> bool {
        self.handle.cancel(reason)
    }

    fn work_class(&self) -> QueuedWorkClass {
        self.work_class
    }

    fn queued_for(&self, now: Instant) -> Duration {
        now.saturating_duration_since(self.enqueued_at)
    }

    fn run(self: Box<Self>, vthread: &Arc<VThreadInner>) {
        if !self.handle.start() {
            return;
        }

        let run_id = vthread.record_running_work(self.work_class);
        let task = self
            .task
            .lock()
            .expect("queued task mutex poisoned")
            .take()
            .expect("queued task should exist when worker starts it");
        let result = with_current_vthread_interruption(vthread, run_id, || {
            self.handle.async_resource.run_in_scope(task)
        });
        if let Some(after_run_hook) = self
            .after_run_hook
            .lock()
            .expect("queued after-run hook mutex poisoned")
            .take()
        {
            after_run_hook();
        }
        let outcome = if result.is_ok() {
            VThreadTaskState::Fulfilled
        } else {
            VThreadTaskState::Rejected
        };
        vthread.record_work_outcome(self.work_class, outcome);
        self.handle.settle(result, outcome);
    }
}

struct QueuedMailboxReceiveWork<T, R, F>
where
    T: Send + 'static,
    R: Send + 'static,
    F: FnOnce(T) -> VThreadResult<R> + Send + 'static,
{
    handle: Arc<TaskInner<R>>,
    enqueued_at: Instant,
    message: Mutex<Option<T>>,
    handler: Mutex<Option<F>>,
}

impl<T, R, F> QueuedMailboxReceiveWork<T, R, F>
where
    T: Send + 'static,
    R: Send + 'static,
    F: FnOnce(T) -> VThreadResult<R> + Send + 'static,
{
    fn new(handle: Arc<TaskInner<R>>, message: T, handler: F) -> Self {
        Self {
            handle,
            enqueued_at: Instant::now(),
            message: Mutex::new(Some(message)),
            handler: Mutex::new(Some(handler)),
        }
    }
}

impl<T, R, F> QueuedWork for QueuedMailboxReceiveWork<T, R, F>
where
    T: Send + 'static,
    R: Send + 'static,
    F: FnOnce(T) -> VThreadResult<R> + Send + 'static,
{
    fn cancel_pending(&self, reason: Option<String>) -> bool {
        self.handle.cancel(reason)
    }

    fn work_class(&self) -> QueuedWorkClass {
        QueuedWorkClass::MailboxReceive
    }

    fn queued_for(&self, now: Instant) -> Duration {
        now.saturating_duration_since(self.enqueued_at)
    }

    fn run(self: Box<Self>, vthread: &Arc<VThreadInner>) {
        if !self.handle.start() {
            return;
        }

        let run_id = vthread.record_running_work(self.work_class());
        let message = self
            .message
            .lock()
            .expect("mailbox receive message mutex poisoned")
            .take()
            .expect("mailbox receive message should exist when delivery starts");
        let handler = self
            .handler
            .lock()
            .expect("mailbox receive handler mutex poisoned")
            .take()
            .expect("mailbox receive handler should exist when delivery starts");
        let result = with_current_vthread_interruption(vthread, run_id, || {
            self.handle.async_resource.run_in_scope(|| handler(message))
        });
        let outcome = if result.is_ok() {
            VThreadTaskState::Fulfilled
        } else {
            VThreadTaskState::Rejected
        };
        vthread.record_work_outcome(self.work_class(), outcome);
        self.handle.settle(result, outcome);
    }
}

#[derive(Default)]
struct IntervalClearOutcome {
    cleared: bool,
    remove_pending_timer: bool,
    record_cancelled: bool,
}

#[derive(Default)]
struct IntervalSharedState {
    lifecycle: VThreadTaskState,
    result: Option<VThreadResult<()>>,
    clear_requested: bool,
    clear_reason: Option<String>,
    fire_count: usize,
}

struct IntervalInner {
    vthread: Weak<VThreadInner>,
    async_resource: AsyncResourceHandle,
    timer_root_record: PublishedVThreadRootRecord,
    handle_root_record: Option<PublishedVThreadRootRecord>,
    queue_roots: Vec<GcRootValue>,
    delay: Duration,
    timer_id: u64,
    callback: Mutex<Box<dyn FnMut() -> VThreadResult<()> + Send>>,
    state: Mutex<IntervalSharedState>,
    condvar: Condvar,
}

impl IntervalInner {
    fn new(
        vthread: Weak<VThreadInner>,
        async_resource: AsyncResourceHandle,
        timer_root_record: PublishedVThreadRootRecord,
        handle_root_record: Option<PublishedVThreadRootRecord>,
        queue_roots: Vec<GcRootValue>,
        delay: Duration,
        timer_id: u64,
        callback: Box<dyn FnMut() -> VThreadResult<()> + Send>,
    ) -> Self {
        Self {
            vthread,
            async_resource,
            timer_root_record,
            handle_root_record,
            queue_roots,
            delay,
            timer_id,
            callback: Mutex::new(callback),
            state: Mutex::new(IntervalSharedState::default()),
            condvar: Condvar::new(),
        }
    }

    fn state(&self) -> VThreadTaskState {
        let state = self.state.lock().expect("interval state mutex poisoned");
        state.lifecycle
    }

    fn fire_count(&self) -> usize {
        let state = self.state.lock().expect("interval state mutex poisoned");
        state.fire_count
    }

    fn start(&self) -> bool {
        let mut state = self.state.lock().expect("interval state mutex poisoned");
        if state.lifecycle != VThreadTaskState::Pending {
            return false;
        }
        state.lifecycle = VThreadTaskState::Running;
        state.fire_count += 1;
        drop(state);
        self.timer_root_record
            .transition(VThreadRootKind::RunningTask)
            .expect("interval timer roots should transition to running");
        true
    }

    fn clear(&self, reason: Option<String>) -> IntervalClearOutcome {
        let mut state = self.state.lock().expect("interval state mutex poisoned");
        match state.lifecycle {
            VThreadTaskState::Pending => {
                state.lifecycle = VThreadTaskState::Cancelled;
                state.result = Some(Err(VThreadError::Cancelled {
                    reason: reason.clone(),
                }));
                drop(state);
                self.retire_records_and_destroy();
                self.condvar.notify_all();
                IntervalClearOutcome {
                    cleared: true,
                    remove_pending_timer: true,
                    record_cancelled: true,
                }
            }
            VThreadTaskState::Running => {
                if !state.clear_requested {
                    state.clear_requested = true;
                    state.clear_reason = reason;
                }
                IntervalClearOutcome {
                    cleared: true,
                    remove_pending_timer: false,
                    record_cancelled: false,
                }
            }
            VThreadTaskState::Rejected
            | VThreadTaskState::Cancelled
            | VThreadTaskState::Fulfilled => IntervalClearOutcome::default(),
        }
    }

    fn wait_for_result(&self) -> VThreadResult<()> {
        let mut state = self.state.lock().expect("interval state mutex poisoned");
        while !state.lifecycle.is_terminal() {
            state = self
                .condvar
                .wait(state)
                .expect("interval state mutex poisoned while waiting for result");
        }
        state
            .result
            .take()
            .expect("interval result should exist when interval is terminal")
    }

    fn run_callback(self: &Arc<Self>) -> VThreadResult<()> {
        let mut callback = self
            .callback
            .lock()
            .expect("interval callback mutex poisoned");
        self.async_resource.run_in_scope(|| callback())
    }

    fn finish_success(self: &Arc<Self>, vthread: &Arc<VThreadInner>) -> VThreadTaskState {
        let mut interval_state = self.state.lock().expect("interval state mutex poisoned");
        let shutdown_reason = {
            let vthread_state = vthread.state.lock().expect("vthread state mutex poisoned");
            vthread_state
                .shutdown
                .as_ref()
                .and_then(|shutdown| shutdown.reason.clone())
        };
        if interval_state.clear_requested || shutdown_reason.is_some() {
            let reason = if interval_state.clear_requested {
                interval_state.clear_reason.clone()
            } else {
                shutdown_reason
            };
            interval_state.lifecycle = VThreadTaskState::Cancelled;
            interval_state.result = Some(Err(VThreadError::Cancelled { reason }));
            drop(interval_state);
            self.retire_records_and_destroy();
            self.condvar.notify_all();
            return VThreadTaskState::Cancelled;
        }

        interval_state.lifecycle = VThreadTaskState::Pending;
        self.timer_root_record
            .transition_with_roots(VThreadRootKind::Timer, self.queue_roots.clone())
            .expect("interval timer roots should transition back to the armed timer state");

        let mut vthread_state = vthread.state.lock().expect("vthread state mutex poisoned");
        let timer_order = vthread.next_timer_order.fetch_add(1, Ordering::Relaxed);
        vthread_state.schedule_timer(
            self.timer_id,
            Instant::now() + self.delay,
            timer_order,
            Box::new(IntervalQueuedWork::new(self.clone())),
        );
        vthread_state.telemetry.max_timer_depth = vthread_state
            .telemetry
            .max_timer_depth
            .max(vthread_state.scheduled_timers.len());
        drop(interval_state);
        drop(vthread_state);
        vthread.condvar.notify_all();
        VThreadTaskState::Fulfilled
    }

    fn finish_rejected(&self, error: VThreadError) -> VThreadTaskState {
        let mut state = self.state.lock().expect("interval state mutex poisoned");
        state.lifecycle = VThreadTaskState::Rejected;
        state.result = Some(Err(error));
        self.condvar.notify_all();
        drop(state);
        self.retire_records_and_destroy();
        VThreadTaskState::Rejected
    }

    fn retire_records_and_destroy(&self) {
        self.timer_root_record
            .retire()
            .expect("interval timer roots should retire");
        if let Some(handle_root_record) = &self.handle_root_record {
            handle_root_record
                .retire()
                .expect("interval handle roots should retire");
        }
        self.async_resource.destroy();
    }
}

struct IntervalQueuedWork {
    interval: Arc<IntervalInner>,
    enqueued_at: Instant,
}

impl IntervalQueuedWork {
    fn new(interval: Arc<IntervalInner>) -> Self {
        Self {
            interval,
            enqueued_at: Instant::now(),
        }
    }
}

impl QueuedWork for IntervalQueuedWork {
    fn cancel_pending(&self, reason: Option<String>) -> bool {
        self.interval.clear(reason).cleared
    }

    fn work_class(&self) -> QueuedWorkClass {
        QueuedWorkClass::Interval
    }

    fn queued_for(&self, now: Instant) -> Duration {
        now.saturating_duration_since(self.enqueued_at)
    }

    fn run(self: Box<Self>, vthread: &Arc<VThreadInner>) {
        if !self.interval.start() {
            return;
        }

        let run_id = vthread.record_running_work(self.work_class());
        let outcome = match with_current_vthread_interruption(vthread, run_id, || {
            self.interval.run_callback()
        }) {
            Ok(()) => self.interval.finish_success(vthread),
            Err(error) => self.interval.finish_rejected(error),
        };
        vthread.record_work_outcome(self.work_class(), outcome);
    }
}

struct TaskInner<T> {
    vthread: Weak<VThreadInner>,
    async_resource: AsyncResourceHandle,
    gc_root_record: PublishedVThreadRootRecord,
    work_class: QueuedWorkClass,
    running_root_kind: Option<VThreadRootKind>,
    task_handle_roots: Vec<GcRootValue>,
    pending_timer_id: Option<u64>,
    destroy_async_resource_on_settle: bool,
    cancel_hook: Mutex<Option<Box<dyn FnOnce(Option<String>) + Send>>>,
    state: Mutex<TaskSharedState<T>>,
    condvar: Condvar,
}

impl<T> TaskInner<T> {
    fn new(
        vthread: Weak<VThreadInner>,
        async_resource: AsyncResourceHandle,
        gc_root_record: PublishedVThreadRootRecord,
        work_class: QueuedWorkClass,
        running_root_kind: Option<VThreadRootKind>,
        task_handle_roots: Vec<GcRootValue>,
        pending_timer_id: Option<u64>,
        destroy_async_resource_on_settle: bool,
        cancel_hook: Option<Box<dyn FnOnce(Option<String>) + Send>>,
    ) -> Self {
        Self {
            vthread,
            async_resource,
            gc_root_record,
            work_class,
            running_root_kind,
            task_handle_roots,
            pending_timer_id,
            destroy_async_resource_on_settle,
            cancel_hook: Mutex::new(cancel_hook),
            state: Mutex::new(TaskSharedState::default()),
            condvar: Condvar::new(),
        }
    }

    fn state(&self) -> VThreadTaskState {
        let state = self.state.lock().expect("task state mutex poisoned");
        state.lifecycle
    }

    fn start(&self) -> bool {
        let mut state = self.state.lock().expect("task state mutex poisoned");
        if state.lifecycle == VThreadTaskState::Pending {
            state.lifecycle = VThreadTaskState::Running;
            drop(state);
            if let Some(running_root_kind) = self.running_root_kind {
                self.gc_root_record
                    .transition(running_root_kind)
                    .expect("accepted vthread work roots should transition to running");
            }
            true
        } else {
            false
        }
    }

    fn cancel(&self, reason: Option<String>) -> bool {
        let mut state = self.state.lock().expect("task state mutex poisoned");
        if state.lifecycle != VThreadTaskState::Pending {
            return false;
        }
        state.lifecycle = VThreadTaskState::Cancelled;
        state.result = Some(Err(VThreadError::Cancelled {
            reason: reason.clone(),
        }));
        let mut wakers = std::mem::take(&mut state.wakers);
        drop(state);
        self.gc_root_record
            .retire()
            .expect("cancelled vthread task roots should retire");
        if self.destroy_async_resource_on_settle {
            self.async_resource.destroy();
        }
        if let Some(cancel_hook) = self
            .cancel_hook
            .lock()
            .expect("task cancel hook mutex poisoned")
            .take()
        {
            cancel_hook(reason.clone());
        }
        wake_all(&mut wakers);
        self.condvar.notify_all();
        true
    }

    fn settle(&self, result: VThreadResult<T>, outcome: VThreadTaskState) {
        if self.task_handle_roots.is_empty() {
            self.gc_root_record
                .retire()
                .expect("settled vthread task roots should retire");
        } else {
            self.gc_root_record
                .transition_with_roots(VThreadRootKind::TaskHandle, self.task_handle_roots.clone())
                .expect("settled vthread task roots should transition to task-handle state");
        }

        let mut state = self.state.lock().expect("task state mutex poisoned");
        state.lifecycle = outcome;
        state.result = Some(result);
        let mut wakers = std::mem::take(&mut state.wakers);
        drop(state);
        let _ = self
            .cancel_hook
            .lock()
            .expect("task cancel hook mutex poisoned")
            .take();
        if self.destroy_async_resource_on_settle {
            self.async_resource.destroy();
        }
        wake_all(&mut wakers);
        self.condvar.notify_all();
    }

    fn wait_for_result(&self) -> VThreadResult<T> {
        let mut state = self.state.lock().expect("task state mutex poisoned");
        while !state.lifecycle.is_terminal() {
            state = self
                .condvar
                .wait(state)
                .expect("task state mutex poisoned while waiting for result");
        }
        let result = state
            .result
            .take()
            .expect("task result should exist when task is terminal");
        drop(state);
        self.gc_root_record
            .retire()
            .expect("consumed vthread task-handle roots should retire");
        result
    }

    fn poll_result(&self, cx: &mut Context<'_>) -> Poll<VThreadResult<T>> {
        let mut state = self.state.lock().expect("task state mutex poisoned");
        if let Some(result) = state.result.take() {
            drop(state);
            self.gc_root_record
                .retire()
                .expect("polled vthread task-handle roots should retire");
            return Poll::Ready(result);
        }
        if state.lifecycle.is_terminal() {
            panic!("polled vthread task after its result was already consumed");
        }
        push_waker(&mut state.wakers, cx.waker());
        Poll::Pending
    }
}

struct TaskSharedState<T> {
    lifecycle: VThreadTaskState,
    result: Option<VThreadResult<T>>,
    wakers: Vec<Waker>,
}

impl<T> Default for TaskSharedState<T> {
    fn default() -> Self {
        Self {
            lifecycle: VThreadTaskState::Pending,
            result: None,
            wakers: Vec::new(),
        }
    }
}

impl VThreadTaskState {
    fn is_terminal(self) -> bool {
        matches!(
            self,
            VThreadTaskState::Fulfilled | VThreadTaskState::Rejected | VThreadTaskState::Cancelled
        )
    }
}

fn push_waker(wakers: &mut Vec<Waker>, candidate: &Waker) {
    if wakers.iter().any(|existing| existing.will_wake(candidate)) {
        return;
    }
    wakers.push(candidate.clone());
}

fn wake_all(wakers: &mut Vec<Waker>) {
    for waker in wakers.drain(..) {
        waker.wake();
    }
}

#[cfg(test)]
mod tests {
    use super::{
        ShutdownRequest, VThread, VThreadError, VThreadMailbox, VThreadResult, VThreadState,
        VThreadTask, VThreadTaskState,
    };
    use crate::runtime::async_context::{
        AsyncContextDomain, AsyncContextRuntime, AsyncContextValue, AsyncHookEventKind,
        AsyncLocalStorageKey, AsyncResourceKind,
    };
    use std::future::Future;
    use std::pin::Pin;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use std::sync::mpsc;
    use std::sync::{Arc, Mutex};
    use std::task::{Context, Poll, RawWaker, RawWakerVTable, Waker};
    use std::thread;
    use std::time::{Duration, Instant};

    fn wait_until(timeout: Duration, mut predicate: impl FnMut() -> bool) {
        let deadline = Instant::now() + timeout;
        while Instant::now() < deadline {
            if predicate() {
                return;
            }
            thread::sleep(Duration::from_millis(1));
        }
        assert!(
            predicate(),
            "predicate did not become true within {:?}",
            timeout
        );
    }

    fn noop_waker() -> Waker {
        unsafe fn clone(_: *const ()) -> RawWaker {
            RawWaker::new(std::ptr::null(), &VTABLE)
        }
        unsafe fn wake(_: *const ()) {}
        unsafe fn wake_by_ref(_: *const ()) {}
        unsafe fn drop(_: *const ()) {}

        static VTABLE: RawWakerVTable = RawWakerVTable::new(clone, wake, wake_by_ref, drop);
        let raw = RawWaker::new(std::ptr::null(), &VTABLE);
        unsafe { Waker::from_raw(raw) }
    }

    fn block_on_task<T>(mut task: VThreadTask<T>) -> VThreadResult<T> {
        let waker = noop_waker();
        let mut context = Context::from_waker(&waker);
        let mut task = Pin::new(&mut task);
        loop {
            match Future::poll(task.as_mut(), &mut context) {
                Poll::Ready(result) => return result,
                Poll::Pending => thread::sleep(Duration::from_millis(1)),
            }
        }
    }

    #[test]
    fn vthread_spawns_backing_thread_lazily_and_transitions_to_idle() -> VThreadResult<()> {
        let vthread = VThread::with_name(Some("gc-worker".to_string()));
        assert_eq!(vthread.state(), VThreadState::Cold);
        assert!(!vthread.has_backing_thread());

        let (started_tx, started_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel();
        let task = vthread.run(move || {
            started_tx
                .send(thread::current().name().map(str::to_string))
                .expect("worker start notification should send");
            release_rx.recv().expect("release signal should arrive");
            Ok::<_, VThreadError>(7usize)
        })?;

        assert!(vthread.has_backing_thread());
        wait_until(Duration::from_secs(1), || {
            vthread.state() == VThreadState::Running
        });
        let thread_name = started_rx
            .recv_timeout(Duration::from_secs(1))
            .expect("worker thread should report its name");
        assert_eq!(thread_name.as_deref(), Some("gc-worker"));

        release_tx.send(()).expect("release should send");
        assert_eq!(task.join()?, 7);
        wait_until(Duration::from_secs(1), || {
            vthread.state() == VThreadState::Idle
        });

        let shutdown = vthread.shutdown(ShutdownRequest::drain());
        shutdown.wait();
        assert_eq!(vthread.state(), VThreadState::Terminated);
        assert!(!vthread.has_backing_thread());
        Ok(())
    }

    #[test]
    fn inbound_tasks_preserve_fifo_order_without_same_vthread_overlap() -> VThreadResult<()> {
        let vthread = VThread::new();
        let events = Arc::new(Mutex::new(Vec::new()));
        let first_started = Arc::new(AtomicBool::new(false));
        let (release_tx, release_rx) = mpsc::channel();

        let first_events = events.clone();
        let first_started_flag = first_started.clone();
        let first = vthread.run(move || {
            first_started_flag.store(true, Ordering::Release);
            first_events
                .lock()
                .expect("events mutex poisoned")
                .push(1u8);
            release_rx.recv().expect("release should arrive");
            first_events
                .lock()
                .expect("events mutex poisoned")
                .push(2u8);
            Ok::<_, VThreadError>(())
        })?;

        wait_until(Duration::from_secs(1), || {
            first_started.load(Ordering::Acquire)
        });

        let second_events = events.clone();
        let second = vthread.run(move || {
            second_events
                .lock()
                .expect("events mutex poisoned")
                .push(3u8);
            Ok::<_, VThreadError>(())
        })?;

        thread::sleep(Duration::from_millis(20));
        assert_eq!(
            events.lock().expect("events mutex poisoned").as_slice(),
            &[1u8]
        );

        release_tx.send(()).expect("release should send");
        first.join()?;
        second.join()?;
        assert_eq!(
            events.lock().expect("events mutex poisoned").as_slice(),
            &[1u8, 2u8, 3u8]
        );
        Ok(())
    }

    #[test]
    fn microtasks_drain_to_quiescence_before_the_next_macrotask() -> VThreadResult<()> {
        let vthread = VThread::new();
        let events = Arc::new(Mutex::new(Vec::new()));
        let (scheduled_tx, scheduled_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel();

        let first_events = events.clone();
        let first_vthread = vthread.clone();
        let first = vthread.run(move || {
            first_events
                .lock()
                .expect("events mutex poisoned")
                .push("task-1-start");
            let nested_vthread = first_vthread.clone();
            let nested_events = first_events.clone();
            first_vthread.queue_microtask(move || {
                nested_events
                    .lock()
                    .expect("events mutex poisoned")
                    .push("micro-1");
                let continuation_events = nested_events.clone();
                nested_vthread.queue_await_continuation(move || {
                    continuation_events
                        .lock()
                        .expect("events mutex poisoned")
                        .push("micro-2");
                    Ok::<_, VThreadError>(())
                })?;
                Ok::<_, VThreadError>(())
            })?;
            scheduled_tx
                .send(())
                .expect("microtask scheduling notification should send");
            release_rx.recv().expect("release should arrive");
            first_events
                .lock()
                .expect("events mutex poisoned")
                .push("task-1-end");
            Ok::<_, VThreadError>(())
        })?;

        scheduled_rx
            .recv_timeout(Duration::from_secs(1))
            .expect("first task should publish its microtasks before release");

        let second_events = events.clone();
        let second = vthread.run(move || {
            second_events
                .lock()
                .expect("events mutex poisoned")
                .push("task-2");
            Ok::<_, VThreadError>(())
        })?;

        release_tx.send(()).expect("release should send");
        first.join()?;
        second.join()?;
        wait_until(Duration::from_secs(1), || {
            events.lock().expect("events mutex poisoned").len() == 5
        });
        assert_eq!(
            events.lock().expect("events mutex poisoned").as_slice(),
            &["task-1-start", "task-1-end", "micro-1", "micro-2", "task-2"]
        );

        let telemetry = vthread.telemetry();
        assert_eq!(telemetry.accepted_microtasks, 2);
        assert_eq!(telemetry.fulfilled_microtasks, 2);
        assert_eq!(telemetry.max_microtask_depth, 1);
        Ok(())
    }

    #[test]
    fn pending_tasks_can_be_cancelled_before_user_code_starts() -> VThreadResult<()> {
        let vthread = VThread::new();
        let (release_tx, release_rx) = mpsc::channel();

        let first = vthread.run(move || {
            release_rx.recv().expect("release should arrive");
            Ok::<_, VThreadError>(())
        })?;
        let second = vthread.run(move || Ok::<_, VThreadError>(9usize))?;

        assert!(second.cancel(Some("no longer needed".to_string())));
        assert_eq!(second.state(), VThreadTaskState::Cancelled);
        assert_eq!(
            second.join(),
            Err(VThreadError::Cancelled {
                reason: Some("no longer needed".to_string()),
            })
        );

        release_tx.send(()).expect("release should send");
        first.join()?;
        let telemetry = vthread.telemetry();
        assert_eq!(telemetry.accepted_tasks, 2);
        assert_eq!(telemetry.cancelled_tasks, 1);
        Ok(())
    }

    #[test]
    fn shutdown_cancel_pending_rejects_new_work_and_cancels_queue() -> VThreadResult<()> {
        let vthread = VThread::new();
        let (release_tx, release_rx) = mpsc::channel();
        let first = vthread.run(move || {
            release_rx.recv().expect("release should arrive");
            Ok::<_, VThreadError>(11usize)
        })?;
        wait_until(Duration::from_secs(1), || {
            vthread.state() == VThreadState::Running
        });
        let second = vthread.run(move || Ok::<_, VThreadError>(12usize))?;

        let shutdown = vthread
            .shutdown(ShutdownRequest::cancel_pending().with_reason("stopping for maintenance"));
        assert_eq!(vthread.state(), VThreadState::ShuttingDown);
        match vthread.run_value(|| 13usize) {
            Err(VThreadError::InvalidState {
                requested: "run",
                state: VThreadState::ShuttingDown,
                reason,
            }) => assert_eq!(reason.as_deref(), Some("stopping for maintenance")),
            _ => panic!("expected shutting-down submission rejection"),
        }

        assert_eq!(
            second.join(),
            Err(VThreadError::Cancelled {
                reason: Some("stopping for maintenance".to_string()),
            })
        );
        release_tx.send(()).expect("release should send");
        assert_eq!(first.join()?, 11);
        shutdown.wait();
        assert_eq!(vthread.state(), VThreadState::Terminated);
        Ok(())
    }

    #[test]
    fn shutdown_cancel_pending_preserves_published_microtasks() -> VThreadResult<()> {
        let vthread = VThread::new();
        let events = Arc::new(Mutex::new(Vec::new()));
        let (scheduled_tx, scheduled_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel();

        let first_events = events.clone();
        let first_vthread = vthread.clone();
        let first = vthread.run(move || {
            first_events
                .lock()
                .expect("events mutex poisoned")
                .push("task-1-start");
            let microtask_events = first_events.clone();
            first_vthread.queue_microtask(move || {
                microtask_events
                    .lock()
                    .expect("events mutex poisoned")
                    .push("micro");
                Ok::<_, VThreadError>(())
            })?;
            scheduled_tx
                .send(())
                .expect("microtask scheduling notification should send");
            release_rx.recv().expect("release should arrive");
            first_events
                .lock()
                .expect("events mutex poisoned")
                .push("task-1-end");
            Ok::<_, VThreadError>(())
        })?;

        scheduled_rx
            .recv_timeout(Duration::from_secs(1))
            .expect("first task should publish its microtask before shutdown");

        let second_events = events.clone();
        let second = vthread.run(move || {
            second_events
                .lock()
                .expect("events mutex poisoned")
                .push("task-2");
            Ok::<_, VThreadError>(())
        })?;

        let shutdown =
            vthread.shutdown(ShutdownRequest::cancel_pending().with_reason("shutdown now"));
        assert_eq!(
            second.join(),
            Err(VThreadError::Cancelled {
                reason: Some("shutdown now".to_string()),
            })
        );

        release_tx.send(()).expect("release should send");
        first.join()?;
        shutdown.wait();

        assert_eq!(
            events.lock().expect("events mutex poisoned").as_slice(),
            &["task-1-start", "task-1-end", "micro"]
        );
        let telemetry = vthread.telemetry();
        assert_eq!(telemetry.cancelled_tasks, 1);
        assert_eq!(telemetry.fulfilled_microtasks, 1);
        Ok(())
    }

    #[test]
    fn shutdown_drain_preserves_already_accepted_work() -> VThreadResult<()> {
        let vthread = VThread::new();
        let (release_tx, release_rx) = mpsc::channel();
        let events = Arc::new(Mutex::new(Vec::new()));

        let first_events = events.clone();
        let first = vthread.run(move || {
            first_events
                .lock()
                .expect("events mutex poisoned")
                .push(1u8);
            release_rx.recv().expect("release should arrive");
            first_events
                .lock()
                .expect("events mutex poisoned")
                .push(2u8);
            Ok::<_, VThreadError>(())
        })?;

        wait_until(Duration::from_secs(1), || {
            vthread.state() == VThreadState::Running
        });

        let second_events = events.clone();
        let second = vthread.run(move || {
            second_events
                .lock()
                .expect("events mutex poisoned")
                .push(3u8);
            Ok::<_, VThreadError>(())
        })?;

        let shutdown = vthread.shutdown(ShutdownRequest::drain().with_reason("drain"));
        match vthread.run_value(|| 5usize) {
            Err(VThreadError::InvalidState {
                requested: "run",
                state: VThreadState::ShuttingDown,
                reason,
            }) => assert_eq!(reason.as_deref(), Some("drain")),
            _ => panic!("expected shutting-down submission rejection"),
        }

        release_tx.send(()).expect("release should send");
        first.join()?;
        second.join()?;
        shutdown.wait();
        assert_eq!(
            events.lock().expect("events mutex poisoned").as_slice(),
            &[1u8, 2u8, 3u8]
        );
        assert_eq!(vthread.state(), VThreadState::Terminated);
        Ok(())
    }

    #[test]
    fn task_handles_are_future_compatible_and_preserve_rejections() -> VThreadResult<()> {
        let vthread = VThread::new();
        let success = vthread.run(move || {
            thread::sleep(Duration::from_millis(10));
            Ok::<_, VThreadError>(42usize)
        })?;
        assert_eq!(block_on_task(success)?, 42);

        let rejection = vthread.run(move || Err::<usize, _>(VThreadError::rejected("boom")))?;
        assert_eq!(
            rejection.join(),
            Err(VThreadError::Rejected("boom".to_string()))
        );
        Ok(())
    }

    #[test]
    fn accepted_tasks_capture_async_context_from_the_submission_scope() -> VThreadResult<()> {
        let async_context = AsyncContextRuntime::new();
        let vthread = VThread::with_name_and_async_context(
            Some("async-context-worker".to_string()),
            async_context.clone(),
        );
        let storage = AsyncLocalStorageKey::new();
        let shared_store = Arc::new(String::from("shared-store"));
        let worker_domain = AsyncContextDomain::VThread(vthread.id());

        async_context.enter_bootstrap_scope(AsyncContextDomain::MainThread, || {
            async_context.run_with_binding(
                &storage,
                AsyncContextValue::shared(shared_store.clone()),
                || {
                    let submit_async_id = async_context.execution_async_id();
                    let task = vthread.run({
                        let async_context = async_context.clone();
                        let storage = storage.clone();
                        let shared_store = shared_store.clone();
                        move || {
                            let snapshot = async_context
                                .current_snapshot()
                                .expect("worker should install the accepted task snapshot");
                            assert_eq!(snapshot.home_domain(), worker_domain);
                            assert_eq!(snapshot.trigger_async_id(), submit_async_id);
                            assert_eq!(async_context.execution_async_id(), snapshot.async_id());
                            assert_eq!(async_context.trigger_async_id(), submit_async_id);
                            let inherited_store = async_context
                                .get_store(&storage)
                                .expect("worker should observe the captured binding");
                            let inherited_store = inherited_store
                                .downcast_shared::<String>()
                                .expect("binding should keep shared identity");
                            assert!(Arc::ptr_eq(&inherited_store, &shared_store));
                            Ok::<_, VThreadError>(snapshot.async_id())
                        }
                    })?;

                    let task_async_id = task.join()?;
                    let events = async_context.take_hook_events();
                    let event_kinds = events.iter().map(|event| event.kind).collect::<Vec<_>>();
                    assert_eq!(
                        event_kinds,
                        vec![
                            AsyncHookEventKind::Init,
                            AsyncHookEventKind::Before,
                            AsyncHookEventKind::After,
                            AsyncHookEventKind::Destroy,
                        ]
                    );
                    assert!(events.iter().all(|event| event.async_id == task_async_id));
                    assert!(
                        events
                            .iter()
                            .all(|event| event.trigger_async_id == submit_async_id)
                    );
                    Ok::<_, VThreadError>(())
                },
            )
        })?;

        Ok(())
    }

    #[test]
    fn queued_microtasks_capture_async_context_from_the_registration_scope() -> VThreadResult<()> {
        let async_context = AsyncContextRuntime::new();
        let vthread = VThread::with_name_and_async_context(
            Some("microtask-context-worker".to_string()),
            async_context.clone(),
        );
        let storage = AsyncLocalStorageKey::new();
        let worker_domain = AsyncContextDomain::VThread(vthread.id());
        let (microtask_tx, microtask_rx) = mpsc::channel();

        async_context.enter_bootstrap_scope(AsyncContextDomain::MainThread, || {
            vthread
                .run({
                    let vthread = vthread.clone();
                    let async_context = async_context.clone();
                    let storage = storage.clone();
                    move || {
                        async_context.run_with_binding(
                            &storage,
                            AsyncContextValue::owned(String::from("microtask-store")),
                            || {
                                let submit_async_id = async_context.execution_async_id();
                                let microtask = vthread.queue_microtask({
                                    let async_context = async_context.clone();
                                    let storage = storage.clone();
                                    move || {
                                        let snapshot = async_context.current_snapshot().expect(
                                            "microtask should install the registration snapshot",
                                        );
                                        assert_eq!(snapshot.home_domain(), worker_domain);
                                        assert_eq!(snapshot.trigger_async_id(), submit_async_id);
                                        assert_eq!(
                                            async_context.execution_async_id(),
                                            snapshot.async_id()
                                        );
                                        let inherited_store =
                                            async_context.get_store(&storage).expect(
                                                "microtask should observe the captured binding",
                                            );
                                        assert_eq!(
                                            inherited_store
                                                .downcast_ref::<String>()
                                                .map(String::as_str),
                                            Some("microtask-store")
                                        );
                                        Ok::<_, VThreadError>(snapshot.async_id())
                                    }
                                })?;
                                microtask_tx
                                    .send((submit_async_id, microtask))
                                    .expect("microtask handle should send");
                                Ok::<_, VThreadError>(())
                            },
                        )
                    }
                })?
                .join()
        })?;

        let (submit_async_id, microtask) = microtask_rx
            .recv_timeout(Duration::from_secs(1))
            .expect("microtask handle should be observable to the test thread");
        let microtask_async_id = microtask.join()?;
        let events = async_context.take_hook_events();
        let microtask_events = events
            .into_iter()
            .filter(|event| event.async_id == microtask_async_id)
            .collect::<Vec<_>>();
        let event_kinds = microtask_events
            .iter()
            .map(|event| event.kind)
            .collect::<Vec<_>>();
        assert_eq!(
            event_kinds,
            vec![
                AsyncHookEventKind::Init,
                AsyncHookEventKind::Before,
                AsyncHookEventKind::After,
                AsyncHookEventKind::Destroy,
            ]
        );
        assert!(
            microtask_events
                .iter()
                .all(|event| event.trigger_async_id == submit_async_id)
        );
        assert!(
            microtask_events
                .iter()
                .all(|event| event.resource_kind == AsyncResourceKind::QueueMicrotask)
        );
        assert!(
            microtask_events
                .iter()
                .all(|event| event.home_domain == worker_domain)
        );
        Ok(())
    }

    #[test]
    fn mailbox_buffers_messages_preserves_fifo_and_runs_on_owner_vthread() -> VThreadResult<()> {
        let producer = VThread::with_name(Some("mailbox-producer".to_string()));
        let consumer = VThread::with_name(Some("mailbox-consumer".to_string()));
        let mailbox = VThreadMailbox::new(consumer.clone());
        let worker_thread_id =
            consumer.run(move || Ok::<_, VThreadError>(thread::current().id()))?;
        let worker_thread_id = worker_thread_id.join()?;
        let first_message = Arc::new(AtomicUsize::new(7));
        let second_message = Arc::new(AtomicUsize::new(9));

        producer
            .run({
                let mailbox = mailbox.clone();
                let first_message = first_message.clone();
                let second_message = second_message.clone();
                move || {
                    mailbox.send(first_message)?;
                    mailbox.send(second_message)?;
                    Ok::<_, VThreadError>(())
                }
            })?
            .join()?;

        let buffered = mailbox.snapshot();
        assert_eq!(buffered.owner_name.as_deref(), Some("mailbox-consumer"));
        assert_eq!(buffered.buffered_messages, 2);
        assert_eq!(buffered.telemetry.sent_messages, 2);

        let first = mailbox.receive_map(move |message: Arc<AtomicUsize>| {
            assert_eq!(thread::current().id(), worker_thread_id);
            Ok::<_, VThreadError>(message.load(Ordering::Acquire))
        })?;
        let second = mailbox.receive_map(move |message: Arc<AtomicUsize>| {
            assert_eq!(thread::current().id(), worker_thread_id);
            Ok::<_, VThreadError>(message.load(Ordering::Acquire))
        })?;

        assert_eq!(first.join()?, 7);
        assert_eq!(second.join()?, 9);
        let mailbox_snapshot = mailbox.snapshot();
        assert_eq!(mailbox_snapshot.buffered_messages, 0);
        assert_eq!(mailbox_snapshot.telemetry.delivered_messages, 2);
        let consumer_telemetry = consumer.telemetry();
        assert_eq!(consumer_telemetry.accepted_mailbox_receives, 2);
        assert_eq!(consumer_telemetry.fulfilled_mailbox_receives, 2);
        Ok(())
    }

    #[test]
    fn mailbox_receives_capture_async_context_from_the_registration_scope() -> VThreadResult<()> {
        let async_context = AsyncContextRuntime::new();
        let consumer = VThread::with_name_and_async_context(
            Some("mailbox-context-consumer".to_string()),
            async_context.clone(),
        );
        let mailbox = VThreadMailbox::new(consumer.clone());
        let storage = AsyncLocalStorageKey::new();
        let shared_store = Arc::new(String::from("mailbox-store"));
        let worker_domain = AsyncContextDomain::VThread(consumer.id());

        let (registration_async_id, receive) =
            async_context.enter_bootstrap_scope(AsyncContextDomain::MainThread, || {
                async_context.run_with_binding(
                    &storage,
                    AsyncContextValue::shared(shared_store.clone()),
                    || {
                        let registration_async_id = async_context.execution_async_id();
                        let receive = mailbox.receive_map({
                            let async_context = async_context.clone();
                            let storage = storage.clone();
                            let shared_store = shared_store.clone();
                            move |value: Arc<usize>| {
                                assert_eq!(*value, 17);
                                let snapshot = async_context.current_snapshot().expect(
                                    "mailbox delivery should install the registration snapshot",
                                );
                                assert_eq!(snapshot.home_domain(), worker_domain);
                                assert_eq!(snapshot.trigger_async_id(), registration_async_id);
                                let inherited_store = async_context
                                    .get_store(&storage)
                                    .expect("mailbox receive should observe the captured binding")
                                    .downcast_shared::<String>()
                                    .expect("binding should keep shared identity");
                                assert!(Arc::ptr_eq(&inherited_store, &shared_store));
                                Ok::<_, VThreadError>(snapshot.async_id())
                            }
                        })?;
                        Ok::<_, VThreadError>((registration_async_id, receive))
                    },
                )
            })?;

        mailbox.send(Arc::new(17usize))?;
        let mailbox_async_id = receive.join()?;
        let mailbox_events = async_context
            .take_hook_events()
            .into_iter()
            .filter(|event| event.async_id == mailbox_async_id)
            .collect::<Vec<_>>();
        assert_eq!(
            mailbox_events
                .iter()
                .map(|event| event.kind)
                .collect::<Vec<_>>(),
            vec![
                AsyncHookEventKind::Init,
                AsyncHookEventKind::Before,
                AsyncHookEventKind::After,
                AsyncHookEventKind::Destroy,
            ]
        );
        assert!(
            mailbox_events
                .iter()
                .all(|event| event.trigger_async_id == registration_async_id)
        );
        assert!(
            mailbox_events
                .iter()
                .all(|event| event.resource_kind == AsyncResourceKind::MailboxReceive)
        );
        assert!(
            mailbox_events
                .iter()
                .all(|event| event.home_domain == worker_domain)
        );
        Ok(())
    }

    #[test]
    fn mailbox_close_cancels_pending_receives_and_rejects_future_operations() -> VThreadResult<()> {
        let consumer = VThread::new();
        let mailbox = VThreadMailbox::<usize>::new(consumer.clone());
        let receive = mailbox.receive()?;
        let pending_snapshot = mailbox.snapshot();
        assert_eq!(pending_snapshot.pending_receives, 1);
        assert_eq!(pending_snapshot.pending_receive_waiters.len(), 1);
        assert_eq!(
            pending_snapshot.pending_receive_waiters[0].vthread_id,
            consumer.id()
        );
        assert_eq!(
            pending_snapshot.pending_receive_waiters[0].work_class,
            "mailbox-receive"
        );
        assert!(mailbox.close(Some("manual close".to_string())));
        assert_eq!(
            receive.join(),
            Err(VThreadError::Cancelled {
                reason: Some("manual close".to_string()),
            })
        );
        assert!(!mailbox.close(Some("ignored".to_string())));
        assert_eq!(
            mailbox.send(1usize),
            Err(VThreadError::Rejected(
                "mailbox is closed: manual close".to_string()
            ))
        );
        match mailbox.receive() {
            Err(VThreadError::Rejected(message)) => {
                assert_eq!(message, "mailbox is closed: manual close")
            }
            _ => panic!("closed mailbox should reject new receives"),
        }
        let snapshot = mailbox.snapshot();
        assert_eq!(snapshot.pending_receives, 0);
        assert_eq!(snapshot.telemetry.cancelled_receives, 1);
        Ok(())
    }

    #[test]
    fn mailbox_owner_shutdown_cancels_pending_receives_and_rejects_sends() -> VThreadResult<()> {
        let consumer = VThread::new();
        let mailbox = VThreadMailbox::<usize>::new(consumer.clone());
        let receive = mailbox.receive()?;
        let pending_snapshot = mailbox.snapshot();
        assert_eq!(pending_snapshot.pending_receives, 1);
        assert_eq!(pending_snapshot.pending_receive_waiters.len(), 1);
        assert_eq!(
            pending_snapshot.pending_receive_waiters[0].vthread_id,
            consumer.id()
        );

        let shutdown =
            consumer.shutdown(ShutdownRequest::cancel_pending().with_reason("owner shutdown"));
        shutdown.wait();
        assert_eq!(
            receive.join(),
            Err(VThreadError::Cancelled {
                reason: Some("owner shutdown".to_string()),
            })
        );
        assert_eq!(
            mailbox.send(1usize),
            Err(VThreadError::Rejected(
                "mailbox is closed: owner shutdown".to_string()
            ))
        );
        let snapshot = mailbox.snapshot();
        assert_eq!(snapshot.closed_reason.as_deref(), Some("owner shutdown"));
        assert_eq!(snapshot.telemetry.cancelled_receives, 1);
        Ok(())
    }

    #[test]
    fn timeout_callbacks_run_after_ready_tasks() -> VThreadResult<()> {
        let vthread = VThread::new();
        let events = Arc::new(Mutex::new(Vec::new()));
        let start = Instant::now();

        let first = vthread.run({
            let events = events.clone();
            move || {
                events.lock().expect("events mutex poisoned").push("task-1");
                Ok::<_, VThreadError>(())
            }
        })?;
        let timer = vthread.set_timeout(Duration::from_millis(25), {
            let events = events.clone();
            move || {
                events.lock().expect("events mutex poisoned").push("timer");
                Ok::<_, VThreadError>(Instant::now())
            }
        })?;
        let second = vthread.run({
            let events = events.clone();
            move || {
                events.lock().expect("events mutex poisoned").push("task-2");
                Ok::<_, VThreadError>(())
            }
        })?;

        first.join()?;
        second.join()?;
        let fired_at = timer.join()?;
        assert!(fired_at.duration_since(start) >= Duration::from_millis(20));
        assert_eq!(
            events.lock().expect("events mutex poisoned").as_slice(),
            &["task-1", "task-2", "timer"]
        );

        let telemetry = vthread.telemetry();
        assert_eq!(telemetry.accepted_timers, 1);
        assert_eq!(telemetry.fulfilled_timers, 1);
        assert_eq!(telemetry.max_timer_depth, 1);
        Ok(())
    }

    #[test]
    fn timers_capture_async_context_from_the_registration_scope() -> VThreadResult<()> {
        let async_context = AsyncContextRuntime::new();
        let vthread = VThread::with_name_and_async_context(
            Some("timer-context-worker".to_string()),
            async_context.clone(),
        );
        let storage = AsyncLocalStorageKey::new();
        let worker_domain = AsyncContextDomain::VThread(vthread.id());

        async_context.enter_bootstrap_scope(AsyncContextDomain::MainThread, || {
            async_context.run_with_binding(
                &storage,
                AsyncContextValue::owned(String::from("timer-store")),
                || {
                    let submit_async_id = async_context.execution_async_id();
                    let timer = vthread.set_timeout(Duration::from_millis(5), {
                        let async_context = async_context.clone();
                        let storage = storage.clone();
                        move || {
                            let snapshot = async_context
                                .current_snapshot()
                                .expect("timer callback should install the registration snapshot");
                            assert_eq!(snapshot.home_domain(), worker_domain);
                            assert_eq!(snapshot.trigger_async_id(), submit_async_id);
                            assert_eq!(async_context.execution_async_id(), snapshot.async_id());
                            let inherited_store = async_context
                                .get_store(&storage)
                                .expect("timer callback should observe the captured binding");
                            assert_eq!(
                                inherited_store.downcast_ref::<String>().map(String::as_str),
                                Some("timer-store")
                            );
                            Ok::<_, VThreadError>(snapshot.async_id())
                        }
                    })?;

                    let timer_async_id = timer.join()?;
                    let timer_events = async_context
                        .take_hook_events()
                        .into_iter()
                        .filter(|event| event.async_id == timer_async_id)
                        .collect::<Vec<_>>();
                    let event_kinds = timer_events
                        .iter()
                        .map(|event| event.kind)
                        .collect::<Vec<_>>();
                    assert_eq!(
                        event_kinds,
                        vec![
                            AsyncHookEventKind::Init,
                            AsyncHookEventKind::Before,
                            AsyncHookEventKind::After,
                            AsyncHookEventKind::Destroy,
                        ]
                    );
                    assert!(
                        timer_events
                            .iter()
                            .all(|event| event.trigger_async_id == submit_async_id)
                    );
                    assert!(
                        timer_events
                            .iter()
                            .all(|event| event.resource_kind == AsyncResourceKind::Timer)
                    );
                    assert!(
                        timer_events
                            .iter()
                            .all(|event| event.home_domain == worker_domain)
                    );
                    Ok::<_, VThreadError>(())
                },
            )
        })?;

        Ok(())
    }

    #[test]
    fn intervals_rearm_and_clear_running_callbacks_without_future_rearms() -> VThreadResult<()> {
        let vthread = VThread::new();
        let fire_count = Arc::new(AtomicUsize::new(0));
        let (second_started_tx, second_started_rx) = mpsc::channel();
        let (second_release_tx, second_release_rx) = mpsc::channel();

        let interval = vthread.set_interval(Duration::from_millis(10), {
            let fire_count = fire_count.clone();
            move || {
                let fire = fire_count.fetch_add(1, Ordering::AcqRel) + 1;
                if fire == 2 {
                    second_started_tx
                        .send(())
                        .expect("second interval fire should signal");
                    second_release_rx
                        .recv()
                        .expect("second interval fire release should arrive");
                }
                Ok::<_, VThreadError>(())
            }
        })?;

        second_started_rx
            .recv_timeout(Duration::from_secs(1))
            .expect("interval should re-arm and begin its second callback");
        assert_eq!(interval.state(), VThreadTaskState::Running);
        assert!(interval.clear(Some("interval complete".to_string())));
        second_release_tx
            .send(())
            .expect("second interval callback release should send");
        assert_eq!(
            interval.wait(),
            Err(VThreadError::Cancelled {
                reason: Some("interval complete".to_string()),
            })
        );
        thread::sleep(Duration::from_millis(30));
        assert_eq!(fire_count.load(Ordering::Acquire), 2);

        let telemetry = vthread.telemetry();
        assert_eq!(telemetry.accepted_intervals, 1);
        assert_eq!(telemetry.fired_interval_callbacks, 1);
        assert_eq!(telemetry.cancelled_intervals, 1);
        Ok(())
    }

    #[test]
    fn intervals_reuse_one_async_resource_snapshot_across_firings() -> VThreadResult<()> {
        let async_context = AsyncContextRuntime::new();
        let vthread = VThread::with_name_and_async_context(
            Some("interval-context-worker".to_string()),
            async_context.clone(),
        );
        let storage = AsyncLocalStorageKey::new();
        let worker_domain = AsyncContextDomain::VThread(vthread.id());
        let fire_count = Arc::new(AtomicUsize::new(0));
        let seen_async_ids = Arc::new(Mutex::new(Vec::new()));
        let (second_started_tx, second_started_rx) = mpsc::channel();
        let (second_release_tx, second_release_rx) = mpsc::channel();

        async_context.enter_bootstrap_scope(AsyncContextDomain::MainThread, || {
            async_context.run_with_binding(
                &storage,
                AsyncContextValue::owned(String::from("interval-store")),
                || {
                    let submit_async_id = async_context.execution_async_id();
                    let interval = vthread.set_interval(Duration::from_millis(10), {
                        let async_context = async_context.clone();
                        let storage = storage.clone();
                        let fire_count = fire_count.clone();
                        let seen_async_ids = seen_async_ids.clone();
                        move || {
                            let fire = fire_count.fetch_add(1, Ordering::AcqRel) + 1;
                            let snapshot = async_context.current_snapshot().expect(
                                "interval callback should install the stable timer snapshot",
                            );
                            assert_eq!(snapshot.home_domain(), worker_domain);
                            assert_eq!(snapshot.trigger_async_id(), submit_async_id);
                            assert_eq!(async_context.execution_async_id(), snapshot.async_id());
                            let inherited_store = async_context
                                .get_store(&storage)
                                .expect("interval callback should observe the captured binding");
                            assert_eq!(
                                inherited_store.downcast_ref::<String>().map(String::as_str),
                                Some("interval-store")
                            );
                            seen_async_ids
                                .lock()
                                .expect("seen async IDs mutex poisoned")
                                .push(snapshot.async_id());
                            if fire == 2 {
                                second_started_tx
                                    .send(())
                                    .expect("second interval fire should signal");
                                second_release_rx
                                    .recv()
                                    .expect("second interval release should arrive");
                            }
                            Ok::<_, VThreadError>(())
                        }
                    })?;

                    second_started_rx
                        .recv_timeout(Duration::from_secs(1))
                        .expect("interval should reach a second firing");
                    assert!(interval.clear(Some("done with interval".to_string())));
                    second_release_tx
                        .send(())
                        .expect("second interval release should send");
                    assert_eq!(
                        interval.wait(),
                        Err(VThreadError::Cancelled {
                            reason: Some("done with interval".to_string()),
                        })
                    );

                    let seen_async_ids = seen_async_ids
                        .lock()
                        .expect("seen async IDs mutex poisoned")
                        .clone();
                    assert_eq!(seen_async_ids.len(), 2);
                    assert_eq!(seen_async_ids[0], seen_async_ids[1]);

                    let interval_events = async_context
                        .take_hook_events()
                        .into_iter()
                        .filter(|event| event.async_id == seen_async_ids[0])
                        .collect::<Vec<_>>();
                    let event_kinds = interval_events
                        .iter()
                        .map(|event| event.kind)
                        .collect::<Vec<_>>();
                    assert_eq!(
                        event_kinds,
                        vec![
                            AsyncHookEventKind::Init,
                            AsyncHookEventKind::Before,
                            AsyncHookEventKind::After,
                            AsyncHookEventKind::Before,
                            AsyncHookEventKind::After,
                            AsyncHookEventKind::Destroy,
                        ]
                    );
                    assert!(
                        interval_events
                            .iter()
                            .all(|event| event.trigger_async_id == submit_async_id)
                    );
                    assert!(
                        interval_events
                            .iter()
                            .all(|event| event.resource_kind == AsyncResourceKind::Timer)
                    );
                    assert!(
                        interval_events
                            .iter()
                            .all(|event| event.home_domain == worker_domain)
                    );
                    Ok::<_, VThreadError>(())
                },
            )
        })?;

        Ok(())
    }

    #[test]
    fn clearing_pending_interval_emits_destroy_before_wait_returns() -> VThreadResult<()> {
        let async_context = AsyncContextRuntime::new();
        let vthread = VThread::with_name_and_async_context(
            Some("interval-pending-clear-worker".to_string()),
            async_context.clone(),
        );
        let worker_domain = AsyncContextDomain::VThread(vthread.id());

        async_context.enter_bootstrap_scope(AsyncContextDomain::MainThread, || {
            let submit_async_id = async_context.execution_async_id();
            let interval =
                vthread.set_interval(Duration::from_secs(30), || Ok::<_, VThreadError>(()))?;
            assert!(interval.clear(Some("clear before first fire".to_string())));
            assert_eq!(
                interval.wait(),
                Err(VThreadError::Cancelled {
                    reason: Some("clear before first fire".to_string()),
                })
            );

            let interval_events = async_context.take_hook_events();
            assert_eq!(interval_events.len(), 2);
            assert_eq!(
                interval_events
                    .iter()
                    .map(|event| event.kind)
                    .collect::<Vec<_>>(),
                vec![AsyncHookEventKind::Init, AsyncHookEventKind::Destroy]
            );
            assert!(
                interval_events
                    .iter()
                    .all(|event| event.resource_kind == AsyncResourceKind::Timer)
            );
            assert!(
                interval_events
                    .iter()
                    .all(|event| event.home_domain == worker_domain)
            );
            assert!(
                interval_events
                    .iter()
                    .all(|event| event.trigger_async_id == submit_async_id)
            );
            Ok::<_, VThreadError>(())
        })?;

        Ok(())
    }

    #[test]
    fn shutdown_drain_allows_one_scheduled_interval_firing_then_stops_rearming() -> VThreadResult<()>
    {
        let vthread = VThread::new();
        let fire_count = Arc::new(AtomicUsize::new(0));
        let (first_fired_tx, first_fired_rx) = mpsc::channel();
        let (second_started_tx, second_started_rx) = mpsc::channel();
        let (second_release_tx, second_release_rx) = mpsc::channel();

        let interval = vthread.set_interval(Duration::from_millis(15), {
            let fire_count = fire_count.clone();
            move || {
                let fire = fire_count.fetch_add(1, Ordering::AcqRel) + 1;
                if fire == 1 {
                    first_fired_tx
                        .send(())
                        .expect("first interval fire should signal");
                } else if fire == 2 {
                    second_started_tx
                        .send(())
                        .expect("second interval fire should signal");
                    second_release_rx
                        .recv()
                        .expect("second interval fire release should arrive");
                }
                Ok::<_, VThreadError>(())
            }
        })?;

        first_fired_rx
            .recv_timeout(Duration::from_secs(1))
            .expect("interval should fire once before shutdown");
        let shutdown =
            vthread.shutdown(ShutdownRequest::drain().with_reason("drain interval re-arm"));
        second_started_rx
            .recv_timeout(Duration::from_secs(1))
            .expect("drain shutdown should preserve the already scheduled next interval firing");
        second_release_tx
            .send(())
            .expect("second interval release should send");

        assert_eq!(
            interval.wait(),
            Err(VThreadError::Cancelled {
                reason: Some("drain interval re-arm".to_string()),
            })
        );
        shutdown.wait();
        thread::sleep(Duration::from_millis(30));
        assert_eq!(fire_count.load(Ordering::Acquire), 2);
        assert_eq!(vthread.state(), VThreadState::Terminated);
        assert_eq!(vthread.telemetry().cancelled_intervals, 1);
        Ok(())
    }

    #[test]
    fn queued_async_callbacks_capture_the_published_async_resource_snapshot() -> VThreadResult<()> {
        let async_context = AsyncContextRuntime::new();
        let vthread = VThread::with_name_and_async_context(
            Some("async-callback-worker".to_string()),
            async_context.clone(),
        );
        let storage = AsyncLocalStorageKey::new();
        let worker_domain = AsyncContextDomain::VThread(vthread.id());

        async_context.enter_bootstrap_scope(AsyncContextDomain::MainThread, || {
            async_context.run_with_binding(
                &storage,
                AsyncContextValue::owned(String::from("native-callback-store")),
                || {
                    let submit_async_id = async_context.execution_async_id();
                    let resource = async_context
                        .create_resource(AsyncResourceKind::NativeAsyncResource, worker_domain);
                    let callback = vthread.queue_async_callback(resource, {
                        let async_context = async_context.clone();
                        let storage = storage.clone();
                        move || {
                            let snapshot = async_context
                                .current_snapshot()
                                .expect("async callback should install its stored snapshot");
                            assert_eq!(snapshot.home_domain(), worker_domain);
                            assert_eq!(snapshot.trigger_async_id(), submit_async_id);
                            assert_eq!(async_context.execution_async_id(), snapshot.async_id());
                            let inherited_store = async_context
                                .get_store(&storage)
                                .expect("async callback should observe the captured binding");
                            assert_eq!(
                                inherited_store.downcast_ref::<String>().map(String::as_str),
                                Some("native-callback-store")
                            );
                            Ok::<_, VThreadError>(snapshot.async_id())
                        }
                    })?;

                    let callback_async_id = callback.join()?;
                    let callback_events = async_context
                        .take_hook_events()
                        .into_iter()
                        .filter(|event| event.async_id == callback_async_id)
                        .collect::<Vec<_>>();
                    let event_kinds = callback_events
                        .iter()
                        .map(|event| event.kind)
                        .collect::<Vec<_>>();
                    assert_eq!(
                        event_kinds,
                        vec![
                            AsyncHookEventKind::Init,
                            AsyncHookEventKind::Before,
                            AsyncHookEventKind::After,
                            AsyncHookEventKind::Destroy,
                        ]
                    );
                    assert!(
                        callback_events
                            .iter()
                            .all(|event| event.trigger_async_id == submit_async_id)
                    );
                    assert!(
                        callback_events
                            .iter()
                            .all(|event| event.resource_kind
                                == AsyncResourceKind::NativeAsyncResource)
                    );
                    assert!(
                        callback_events
                            .iter()
                            .all(|event| event.home_domain == worker_domain)
                    );
                    Ok::<_, VThreadError>(())
                },
            )
        })?;

        Ok(())
    }

    #[test]
    fn shutdown_cancel_pending_cancels_not_yet_fired_timers() -> VThreadResult<()> {
        let vthread = VThread::new();
        let timer = vthread.set_timeout(Duration::from_secs(30), || Ok::<_, VThreadError>(()))?;

        let shutdown =
            vthread.shutdown(ShutdownRequest::cancel_pending().with_reason("shutdown now"));
        assert_eq!(
            timer.join(),
            Err(VThreadError::Cancelled {
                reason: Some("shutdown now".to_string()),
            })
        );
        shutdown.wait();
        assert_eq!(vthread.state(), VThreadState::Terminated);

        let telemetry = vthread.telemetry();
        assert_eq!(telemetry.cancelled_timers, 1);
        Ok(())
    }

    #[test]
    fn cancelled_pending_tasks_destroy_async_resources_without_before_or_after() -> VThreadResult<()>
    {
        let async_context = AsyncContextRuntime::new();
        let vthread = VThread::with_name_and_async_context(
            Some("cancelled-task-worker".to_string()),
            async_context.clone(),
        );

        async_context.enter_bootstrap_scope(AsyncContextDomain::MainThread, || {
            let submit_async_id = async_context.execution_async_id();
            let (release_tx, release_rx) = mpsc::channel();
            let first = vthread.run(move || {
                release_rx.recv().expect("release should arrive");
                Ok::<_, VThreadError>(())
            })?;

            wait_until(Duration::from_secs(1), || {
                vthread.state() == VThreadState::Running
            });

            let second = vthread.run({
                let async_context = async_context.clone();
                move || {
                    assert_ne!(async_context.execution_async_id(), 0);
                    Ok::<_, VThreadError>(())
                }
            })?;

            let cancelled_snapshot_id = second.inner.async_resource.snapshot().async_id();
            assert!(second.cancel(Some("skip this task".to_string())));
            assert_eq!(
                second.join(),
                Err(VThreadError::Cancelled {
                    reason: Some("skip this task".to_string()),
                })
            );

            release_tx.send(()).expect("release should send");
            first.join()?;

            let events = async_context.take_hook_events();
            let cancelled_events = events
                .into_iter()
                .filter(|event| event.async_id == cancelled_snapshot_id)
                .collect::<Vec<_>>();
            let cancelled_kinds = cancelled_events
                .iter()
                .map(|event| event.kind)
                .collect::<Vec<_>>();
            assert_eq!(
                cancelled_kinds,
                vec![AsyncHookEventKind::Init, AsyncHookEventKind::Destroy]
            );
            assert!(
                cancelled_events
                    .iter()
                    .all(|event| event.trigger_async_id == submit_async_id)
            );
            Ok::<_, VThreadError>(())
        })?;

        Ok(())
    }
}
