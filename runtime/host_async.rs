use super::async_context::{AsyncResourceHandle, AsyncResourceKind};
use super::host_wait::{
    HostWaitGuard, HostWaitKind, HostWaitOutcome, HostWaitResource, HostWaitSite, HostWaitSnapshot,
};
use super::vthread::{VThread, VThreadError, VThreadGcTaskRoots, VThreadResult, VThreadTask};
use std::fmt;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HostAsyncCompletionKind {
    HostIo,
    AddonIo,
}

impl HostAsyncCompletionKind {
    const fn wait_site(self, detail: &'static str) -> HostWaitSite {
        match self {
            Self::HostIo => HostWaitSite::new(HostWaitKind::HostIo, detail)
                .with_native_safe(true)
                .with_interruptible(true),
            Self::AddonIo => HostWaitSite::new(HostWaitKind::AddonShim, detail)
                .with_native_safe(true)
                .with_interruptible(true),
        }
    }

    const fn async_resource_kind(self) -> AsyncResourceKind {
        match self {
            Self::HostIo => AsyncResourceKind::IoHandle,
            Self::AddonIo => AsyncResourceKind::NativeAsyncResource,
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum HostAsyncCompletionError {
    AlreadyDispatched,
    Closed { reason: Option<String> },
    Queue(VThreadError),
}

impl fmt::Display for HostAsyncCompletionError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::AlreadyDispatched => {
                formatter.write_str("host async completion already dispatched")
            }
            Self::Closed { reason } => match reason {
                Some(reason) => write!(formatter, "host async completion is closed: {reason}"),
                None => formatter.write_str("host async completion is closed"),
            },
            Self::Queue(error) => write!(formatter, "{error}"),
        }
    }
}

impl std::error::Error for HostAsyncCompletionError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Queue(error) => Some(error),
            Self::AlreadyDispatched | Self::Closed { .. } => None,
        }
    }
}

#[derive(Clone)]
pub struct HostAsyncCompletion {
    inner: Arc<HostAsyncCompletionInner>,
}

struct HostAsyncCompletionInner {
    created_at: Instant,
    owner: VThread,
    kind: HostAsyncCompletionKind,
    wait_resource: Arc<HostWaitResource>,
    state: Mutex<HostAsyncCompletionState>,
    telemetry: Mutex<HostAsyncCompletionTelemetryState>,
}

enum HostAsyncCompletionState {
    Pending(AsyncResourceHandle),
    Dispatching,
    Dispatched,
    Closed { reason: Option<String> },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HostAsyncCompletionStateSnapshot {
    Pending,
    Dispatching,
    Dispatched,
    Closed { reason: Option<String> },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HostAsyncWaitOutcome {
    Dispatched,
    TimedOut,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct HostAsyncCompletionTelemetryState {
    dispatch_attempts: u64,
    successful_dispatches: u64,
    owner_task_queue_depth_at_last_dispatch: usize,
    owner_max_observed_task_queue_depth: usize,
    last_lifetime_to_dispatch: Option<Duration>,
    max_lifetime_to_dispatch: Option<Duration>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HostAsyncCompletionTelemetrySnapshot {
    pub state: HostAsyncCompletionStateSnapshot,
    pub dispatch_attempts: u64,
    pub successful_dispatches: u64,
    pub current_waiter_depth: usize,
    pub owner_task_queue_depth_at_last_dispatch: usize,
    pub owner_max_observed_task_queue_depth: usize,
    pub last_lifetime_to_dispatch: Option<Duration>,
    pub max_lifetime_to_dispatch: Option<Duration>,
}

impl HostAsyncCompletionTelemetryState {
    fn record_dispatch_attempt(&mut self) {
        self.dispatch_attempts = self
            .dispatch_attempts
            .checked_add(1)
            .expect("host async dispatch-attempt counter overflowed");
    }

    fn record_success(&mut self, owner_task_queue_depth: usize, lifetime_to_dispatch: Duration) {
        self.successful_dispatches = self
            .successful_dispatches
            .checked_add(1)
            .expect("host async successful-dispatch counter overflowed");
        self.owner_task_queue_depth_at_last_dispatch = owner_task_queue_depth;
        self.owner_max_observed_task_queue_depth = self
            .owner_max_observed_task_queue_depth
            .max(owner_task_queue_depth);
        self.last_lifetime_to_dispatch = Some(lifetime_to_dispatch);
        self.max_lifetime_to_dispatch = Some(
            self.max_lifetime_to_dispatch
                .map(|current| current.max(lifetime_to_dispatch))
                .unwrap_or(lifetime_to_dispatch),
        );
    }
}

impl HostAsyncCompletion {
    pub fn host_io(owner: &VThread, detail: &'static str) -> Self {
        Self::new(owner, HostAsyncCompletionKind::HostIo, detail)
    }

    pub fn addon_io(owner: &VThread, detail: &'static str) -> Self {
        Self::new(owner, HostAsyncCompletionKind::AddonIo, detail)
    }

    fn new(owner: &VThread, kind: HostAsyncCompletionKind, detail: &'static str) -> Self {
        let async_resource = owner.async_context().create_resource(
            kind.async_resource_kind(),
            super::async_context::AsyncContextDomain::VThread(owner.id()),
        );
        Self {
            inner: Arc::new(HostAsyncCompletionInner {
                created_at: Instant::now(),
                owner: owner.clone(),
                kind,
                wait_resource: HostWaitResource::with_vthread_owner(kind.wait_site(detail), owner),
                state: Mutex::new(HostAsyncCompletionState::Pending(async_resource)),
                telemetry: Mutex::new(HostAsyncCompletionTelemetryState::default()),
            }),
        }
    }

    pub fn kind(&self) -> HostAsyncCompletionKind {
        self.inner.kind
    }

    pub fn site(&self) -> HostWaitSite {
        self.inner.wait_resource.site()
    }

    pub fn begin_wait(&self) -> HostWaitGuard<'_> {
        self.inner.wait_resource.begin_wait()
    }

    pub fn snapshot(&self) -> HostWaitSnapshot {
        self.inner.wait_resource.snapshot()
    }

    pub fn telemetry_snapshot(&self) -> HostAsyncCompletionTelemetrySnapshot {
        let waiter_depth = self.inner.wait_resource.snapshot().waiting.len();
        let state = self.inner.state_snapshot();
        let telemetry = *self
            .inner
            .telemetry
            .lock()
            .expect("host async completion telemetry mutex poisoned");
        HostAsyncCompletionTelemetrySnapshot {
            state,
            dispatch_attempts: telemetry.dispatch_attempts,
            successful_dispatches: telemetry.successful_dispatches,
            current_waiter_depth: waiter_depth,
            owner_task_queue_depth_at_last_dispatch: telemetry
                .owner_task_queue_depth_at_last_dispatch,
            owner_max_observed_task_queue_depth: telemetry.owner_max_observed_task_queue_depth,
            last_lifetime_to_dispatch: telemetry.last_lifetime_to_dispatch,
            max_lifetime_to_dispatch: telemetry.max_lifetime_to_dispatch,
        }
    }

    pub fn wait(&self) -> VThreadResult<()> {
        match self.readiness_state() {
            HostAsyncCompletionReadiness::Dispatched => return Ok(()),
            HostAsyncCompletionReadiness::Closed { reason } => {
                return Err(closed_completion_error(reason));
            }
            HostAsyncCompletionReadiness::Pending => {}
        }

        self.inner.wait_resource.wait()?;
        match self.readiness_state() {
            HostAsyncCompletionReadiness::Dispatched => Ok(()),
            HostAsyncCompletionReadiness::Closed { reason } => Err(closed_completion_error(reason)),
            HostAsyncCompletionReadiness::Pending => Err(VThreadError::rejected(
                "host async completion woke without a dispatched callback or close",
            )),
        }
    }

    pub fn wait_timeout(&self, timeout: Duration) -> VThreadResult<HostAsyncWaitOutcome> {
        match self.readiness_state() {
            HostAsyncCompletionReadiness::Dispatched => {
                return Ok(HostAsyncWaitOutcome::Dispatched);
            }
            HostAsyncCompletionReadiness::Closed { reason } => {
                return Err(closed_completion_error(reason));
            }
            HostAsyncCompletionReadiness::Pending => {}
        }

        let wait_outcome = self.inner.wait_resource.wait_timeout(timeout)?;
        match self.readiness_state() {
            HostAsyncCompletionReadiness::Dispatched => Ok(HostAsyncWaitOutcome::Dispatched),
            HostAsyncCompletionReadiness::Closed { reason } => Err(closed_completion_error(reason)),
            HostAsyncCompletionReadiness::Pending => match wait_outcome {
                HostWaitOutcome::TimedOut => Ok(HostAsyncWaitOutcome::TimedOut),
                HostWaitOutcome::Notified => Err(VThreadError::rejected(
                    "host async completion woke without a dispatched callback or close",
                )),
            },
        }
    }

    pub fn dispatch<T, F>(&self, task: F) -> Result<VThreadTask<T>, HostAsyncCompletionError>
    where
        T: Send + 'static,
        F: FnOnce() -> VThreadResult<T> + Send + 'static,
    {
        self.dispatch_with_gc_roots(VThreadGcTaskRoots::default(), task)
    }

    pub fn dispatch_with_gc_roots<T, F>(
        &self,
        gc_roots: VThreadGcTaskRoots,
        task: F,
    ) -> Result<VThreadTask<T>, HostAsyncCompletionError>
    where
        T: Send + 'static,
        F: FnOnce() -> VThreadResult<T> + Send + 'static,
    {
        self.inner
            .telemetry
            .lock()
            .expect("host async completion telemetry mutex poisoned")
            .record_dispatch_attempt();
        let async_resource = {
            let mut state = self
                .inner
                .state
                .lock()
                .expect("host async completion state mutex poisoned");
            match std::mem::replace(&mut *state, HostAsyncCompletionState::Dispatching) {
                HostAsyncCompletionState::Pending(async_resource) => async_resource,
                HostAsyncCompletionState::Dispatching => {
                    *state = HostAsyncCompletionState::Dispatching;
                    return Err(HostAsyncCompletionError::AlreadyDispatched);
                }
                HostAsyncCompletionState::Dispatched => {
                    *state = HostAsyncCompletionState::Dispatched;
                    return Err(HostAsyncCompletionError::AlreadyDispatched);
                }
                HostAsyncCompletionState::Closed { reason } => {
                    *state = HostAsyncCompletionState::Closed {
                        reason: reason.clone(),
                    };
                    return Err(HostAsyncCompletionError::Closed { reason });
                }
            }
        };

        match self
            .inner
            .owner
            .queue_async_callback_with_gc_roots_recording_depth(
                async_resource.clone(),
                gc_roots,
                task,
            ) {
            Ok((callback, owner_task_queue_depth)) => {
                let lifetime_to_dispatch = self.inner.created_at.elapsed();
                self.inner
                    .telemetry
                    .lock()
                    .expect("host async completion telemetry mutex poisoned")
                    .record_success(owner_task_queue_depth, lifetime_to_dispatch);
                *self
                    .inner
                    .state
                    .lock()
                    .expect("host async completion state mutex poisoned") =
                    HostAsyncCompletionState::Dispatched;
                self.inner.wait_resource.notify_all();
                Ok(callback)
            }
            Err(error) => {
                async_resource.destroy();
                let reason = Some(error.to_string());
                *self
                    .inner
                    .state
                    .lock()
                    .expect("host async completion state mutex poisoned") =
                    HostAsyncCompletionState::Closed {
                        reason: reason.clone(),
                    };
                self.inner.wait_resource.notify_all();
                Err(HostAsyncCompletionError::Queue(error))
            }
        }
    }

    pub fn close(&self, reason: Option<String>) -> bool {
        self.inner.close(reason)
    }

    fn readiness_state(&self) -> HostAsyncCompletionReadiness {
        let state = self
            .inner
            .state
            .lock()
            .expect("host async completion state mutex poisoned");
        match &*state {
            HostAsyncCompletionState::Pending(_) | HostAsyncCompletionState::Dispatching => {
                HostAsyncCompletionReadiness::Pending
            }
            HostAsyncCompletionState::Dispatched => HostAsyncCompletionReadiness::Dispatched,
            HostAsyncCompletionState::Closed { reason } => HostAsyncCompletionReadiness::Closed {
                reason: reason.clone(),
            },
        }
    }
}

impl HostAsyncCompletionInner {
    fn state_snapshot(&self) -> HostAsyncCompletionStateSnapshot {
        let state = self
            .state
            .lock()
            .expect("host async completion state mutex poisoned");
        match &*state {
            HostAsyncCompletionState::Pending(_) => HostAsyncCompletionStateSnapshot::Pending,
            HostAsyncCompletionState::Dispatching => HostAsyncCompletionStateSnapshot::Dispatching,
            HostAsyncCompletionState::Dispatched => HostAsyncCompletionStateSnapshot::Dispatched,
            HostAsyncCompletionState::Closed { reason } => {
                HostAsyncCompletionStateSnapshot::Closed {
                    reason: reason.clone(),
                }
            }
        }
    }

    fn close(&self, reason: Option<String>) -> bool {
        let async_resource = {
            let mut state = self
                .state
                .lock()
                .expect("host async completion state mutex poisoned");
            match std::mem::replace(
                &mut *state,
                HostAsyncCompletionState::Closed {
                    reason: reason.clone(),
                },
            ) {
                HostAsyncCompletionState::Pending(async_resource) => Some(async_resource),
                HostAsyncCompletionState::Dispatching => {
                    *state = HostAsyncCompletionState::Dispatching;
                    None
                }
                HostAsyncCompletionState::Dispatched => {
                    *state = HostAsyncCompletionState::Dispatched;
                    None
                }
                HostAsyncCompletionState::Closed { reason: existing } => {
                    *state = HostAsyncCompletionState::Closed { reason: existing };
                    None
                }
            }
        };

        let Some(async_resource) = async_resource else {
            return false;
        };
        self.wait_resource.notify_all();
        async_resource.destroy();
        true
    }
}

impl Drop for HostAsyncCompletionInner {
    fn drop(&mut self) {
        let _ = self.close(Some("host async completion dropped".to_string()));
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum HostAsyncCompletionReadiness {
    Pending,
    Dispatched,
    Closed { reason: Option<String> },
}

fn closed_completion_error(reason: Option<String>) -> VThreadError {
    VThreadError::rejected(match reason {
        Some(reason) => format!("host async completion is closed: {reason}"),
        None => "host async completion is closed".to_string(),
    })
}
