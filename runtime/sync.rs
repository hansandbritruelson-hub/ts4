use super::vthread::{
    VThreadError, VThreadInterruptionCheckpoint, VThreadResult, current_vthread_execution,
    current_vthread_interruption_checkpoint,
};
use std::cell::UnsafeCell;
use std::collections::{BTreeMap, VecDeque};
use std::marker::PhantomData;
use std::ops::{Deref, DerefMut};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Condvar, Mutex, MutexGuard};
use std::thread;
use std::time::{Duration, Instant};

static NEXT_SYNC_RESOURCE_ID: AtomicUsize = AtomicUsize::new(1);
const INTERRUPTIBLE_WAIT_POLL_INTERVAL: Duration = Duration::from_millis(10);

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SyncParticipant {
    pub vthread_id: Option<usize>,
    pub vthread_name: Option<String>,
    pub thread_name: Option<String>,
    pub thread_id: String,
    pub work_class: Option<&'static str>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SyncWaiterSnapshot {
    pub ticket: u64,
    pub participant: SyncParticipant,
    pub waiting_for: Duration,
}

pub(crate) fn current_participant() -> SyncParticipant {
    let thread = thread::current();
    let execution = current_vthread_execution();
    SyncParticipant {
        vthread_id: execution.as_ref().map(|execution| execution.vthread_id),
        vthread_name: execution
            .as_ref()
            .and_then(|execution| execution.vthread_name.clone()),
        thread_name: thread.name().map(ToOwned::to_owned),
        thread_id: format!("{:?}", thread.id()),
        work_class: execution.as_ref().map(|execution| execution.work_class),
    }
}

fn next_sync_resource_id() -> usize {
    NEXT_SYNC_RESOURCE_ID.fetch_add(1, Ordering::Relaxed)
}

fn wait_interruptibly<'a, T>(
    condvar: &Condvar,
    state: MutexGuard<'a, T>,
    checkpoint: Option<&VThreadInterruptionCheckpoint>,
) -> Result<MutexGuard<'a, T>, (MutexGuard<'a, T>, VThreadError)> {
    if let Some(checkpoint) = checkpoint {
        if let Err(error) = checkpoint.check() {
            return Err((state, error));
        }
        let (state, _) = condvar
            .wait_timeout(state, INTERRUPTIBLE_WAIT_POLL_INTERVAL)
            .expect("vthread synchronization state poisoned while waiting");
        if let Err(error) = checkpoint.check() {
            return Err((state, error));
        }
        Ok(state)
    } else {
        Ok(condvar
            .wait(state)
            .expect("vthread synchronization state poisoned while waiting"))
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct VThreadMutexTelemetry {
    pub acquisitions: usize,
    pub contended_acquisitions: usize,
    pub releases: usize,
    pub max_waiters: usize,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct VThreadMutexSnapshot {
    pub resource_id: usize,
    pub locked: bool,
    pub owner: Option<SyncParticipant>,
    pub owner_held_for: Option<Duration>,
    pub waiting: Vec<SyncWaiterSnapshot>,
    pub telemetry: VThreadMutexTelemetry,
}

#[derive(Clone, Debug)]
struct MutexWaiter {
    participant: SyncParticipant,
    waiting_since: Instant,
}

#[derive(Default)]
struct MutexState {
    locked: bool,
    next_ticket: u64,
    serving_ticket: u64,
    owner: Option<SyncParticipant>,
    owner_since: Option<Instant>,
    waiters: BTreeMap<u64, MutexWaiter>,
    telemetry: VThreadMutexTelemetry,
}

pub struct VThreadMutex<T> {
    id: usize,
    state: Mutex<MutexState>,
    condvar: Condvar,
    value: UnsafeCell<T>,
}

impl<T> VThreadMutex<T> {
    pub fn new(value: T) -> Self {
        Self {
            id: next_sync_resource_id(),
            state: Mutex::new(MutexState::default()),
            condvar: Condvar::new(),
            value: UnsafeCell::new(value),
        }
    }

    pub fn lock(&self) -> VThreadMutexGuard<'_, T> {
        self.lock_with_participant(current_participant())
    }

    pub fn lock_interruptible(&self) -> VThreadResult<VThreadMutexGuard<'_, T>> {
        let participant = current_participant();
        let checkpoint = current_vthread_interruption_checkpoint();
        self.lock_with_participant_interruptible(participant, checkpoint.as_ref())
    }

    pub fn try_lock(&self) -> Option<VThreadMutexGuard<'_, T>> {
        let participant = current_participant();
        let mut state = self.state.lock().expect("vthread mutex state poisoned");
        if state.locked || !state.waiters.is_empty() {
            return None;
        }
        state.locked = true;
        state.next_ticket += 1;
        state.serving_ticket += 1;
        state.owner = Some(participant.clone());
        state.owner_since = Some(Instant::now());
        state.telemetry.acquisitions += 1;
        Some(VThreadMutexGuard {
            mutex: self,
            participant,
            _not_send: PhantomData,
        })
    }

    pub fn snapshot(&self) -> VThreadMutexSnapshot {
        let state = self.state.lock().expect("vthread mutex state poisoned");
        let now = Instant::now();
        VThreadMutexSnapshot {
            resource_id: self.id,
            locked: state.locked,
            owner: state.owner.clone(),
            owner_held_for: state
                .owner_since
                .map(|since| now.saturating_duration_since(since)),
            waiting: state
                .waiters
                .iter()
                .map(|(ticket, waiter)| SyncWaiterSnapshot {
                    ticket: *ticket,
                    participant: waiter.participant.clone(),
                    waiting_for: now.saturating_duration_since(waiter.waiting_since),
                })
                .collect(),
            telemetry: state.telemetry,
        }
    }

    pub fn telemetry(&self) -> VThreadMutexTelemetry {
        self.snapshot().telemetry
    }

    fn lock_with_participant(&self, participant: SyncParticipant) -> VThreadMutexGuard<'_, T> {
        self.lock_with_participant_inner(participant, None)
            .expect("non-interruptible mutex acquisition should not fail")
    }

    fn lock_with_participant_interruptible(
        &self,
        participant: SyncParticipant,
        checkpoint: Option<&VThreadInterruptionCheckpoint>,
    ) -> VThreadResult<VThreadMutexGuard<'_, T>> {
        self.lock_with_participant_inner(participant, checkpoint)
    }

    fn lock_with_participant_inner(
        &self,
        participant: SyncParticipant,
        checkpoint: Option<&VThreadInterruptionCheckpoint>,
    ) -> VThreadResult<VThreadMutexGuard<'_, T>> {
        let mut state = self.state.lock().expect("vthread mutex state poisoned");
        let ticket = state.next_ticket;
        state.next_ticket += 1;
        state.waiters.insert(
            ticket,
            MutexWaiter {
                participant: participant.clone(),
                waiting_since: Instant::now(),
            },
        );
        state.telemetry.max_waiters = state.telemetry.max_waiters.max(state.waiters.len());
        let mut waited = false;
        while state.locked || ticket != state.serving_ticket {
            waited = true;
            state = if checkpoint.is_some() {
                match wait_interruptibly(&self.condvar, state, checkpoint) {
                    Ok(state) => state,
                    Err((mut state, error)) => {
                        state.waiters.remove(&ticket);
                        self.condvar.notify_all();
                        return Err(error);
                    }
                }
            } else {
                self.condvar
                    .wait(state)
                    .expect("vthread mutex state poisoned while waiting")
            };
        }
        state.waiters.remove(&ticket);
        state.locked = true;
        state.serving_ticket += 1;
        state.owner = Some(participant.clone());
        state.owner_since = Some(Instant::now());
        state.telemetry.acquisitions += 1;
        if waited {
            state.telemetry.contended_acquisitions += 1;
        }
        Ok(VThreadMutexGuard {
            mutex: self,
            participant,
            _not_send: PhantomData,
        })
    }

    fn unlock_internal(&self) {
        let mut state = self.state.lock().expect("vthread mutex state poisoned");
        if !state.locked {
            return;
        }
        state.locked = false;
        state.owner = None;
        state.owner_since = None;
        state.telemetry.releases += 1;
        self.condvar.notify_all();
    }
}

unsafe impl<T: Send> Send for VThreadMutex<T> {}
unsafe impl<T: Send> Sync for VThreadMutex<T> {}

pub struct VThreadMutexGuard<'a, T> {
    mutex: &'a VThreadMutex<T>,
    participant: SyncParticipant,
    _not_send: PhantomData<*mut ()>,
}

impl<T> Deref for VThreadMutexGuard<'_, T> {
    type Target = T;

    fn deref(&self) -> &Self::Target {
        unsafe { &*self.mutex.value.get() }
    }
}

impl<T> DerefMut for VThreadMutexGuard<'_, T> {
    fn deref_mut(&mut self) -> &mut Self::Target {
        unsafe { &mut *self.mutex.value.get() }
    }
}

impl<T> Drop for VThreadMutexGuard<'_, T> {
    fn drop(&mut self) {
        self.mutex.unlock_internal();
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct VThreadConditionVariableTelemetry {
    pub waits: usize,
    pub notify_one_calls: usize,
    pub notify_all_calls: usize,
    pub max_waiters: usize,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct VThreadConditionVariableSnapshot {
    pub resource_id: usize,
    pub waiting: Vec<SyncWaiterSnapshot>,
    pub telemetry: VThreadConditionVariableTelemetry,
}

#[derive(Clone, Debug)]
struct ConditionWaiter {
    id: u64,
    participant: SyncParticipant,
    waiting_since: Instant,
    signaled: bool,
}

#[derive(Default)]
struct ConditionState {
    next_id: u64,
    waiters: VecDeque<ConditionWaiter>,
    telemetry: VThreadConditionVariableTelemetry,
}

pub struct VThreadConditionVariable {
    id: usize,
    state: Mutex<ConditionState>,
    condvar: Condvar,
}

impl VThreadConditionVariable {
    pub fn new() -> Self {
        Self {
            id: next_sync_resource_id(),
            state: Mutex::new(ConditionState::default()),
            condvar: Condvar::new(),
        }
    }

    pub fn snapshot(&self) -> VThreadConditionVariableSnapshot {
        let state = self
            .state
            .lock()
            .expect("vthread condition-variable state poisoned");
        let now = Instant::now();
        VThreadConditionVariableSnapshot {
            resource_id: self.id,
            waiting: state
                .waiters
                .iter()
                .map(|waiter| SyncWaiterSnapshot {
                    ticket: waiter.id,
                    participant: waiter.participant.clone(),
                    waiting_for: now.saturating_duration_since(waiter.waiting_since),
                })
                .collect(),
            telemetry: state.telemetry,
        }
    }

    pub fn telemetry(&self) -> VThreadConditionVariableTelemetry {
        self.snapshot().telemetry
    }

    pub fn notify_one(&self) {
        let mut state = self
            .state
            .lock()
            .expect("vthread condition-variable state poisoned");
        state.telemetry.notify_one_calls += 1;
        if let Some(waiter) = state.waiters.iter_mut().find(|waiter| !waiter.signaled) {
            waiter.signaled = true;
            self.condvar.notify_all();
        }
    }

    pub fn notify_all(&self) {
        let mut state = self
            .state
            .lock()
            .expect("vthread condition-variable state poisoned");
        state.telemetry.notify_all_calls += 1;
        for waiter in &mut state.waiters {
            waiter.signaled = true;
        }
        self.condvar.notify_all();
    }

    pub fn wait<'a, T>(&self, guard: VThreadMutexGuard<'a, T>) -> VThreadMutexGuard<'a, T> {
        let mutex = guard.mutex;
        let participant = guard.participant.clone();
        let mut state = self
            .state
            .lock()
            .expect("vthread condition-variable state poisoned");
        let waiter_id = state.next_id;
        state.next_id += 1;
        state.waiters.push_back(ConditionWaiter {
            id: waiter_id,
            participant: participant.clone(),
            waiting_since: Instant::now(),
            signaled: false,
        });
        state.telemetry.waits += 1;
        state.telemetry.max_waiters = state.telemetry.max_waiters.max(state.waiters.len());
        std::mem::forget(guard);
        mutex.unlock_internal();
        while !state
            .waiters
            .iter()
            .find(|waiter| waiter.id == waiter_id)
            .map(|waiter| waiter.signaled)
            .unwrap_or(false)
        {
            state = self
                .condvar
                .wait(state)
                .expect("vthread condition-variable state poisoned while waiting");
        }
        let position = state
            .waiters
            .iter()
            .position(|waiter| waiter.id == waiter_id)
            .expect("condition waiter should remain registered until wake");
        state.waiters.remove(position);
        drop(state);
        mutex.lock_with_participant(participant)
    }

    pub fn wait_interruptible<'a, T>(
        &self,
        guard: VThreadMutexGuard<'a, T>,
    ) -> VThreadResult<VThreadMutexGuard<'a, T>> {
        let mutex = guard.mutex;
        let participant = guard.participant.clone();
        let checkpoint = current_vthread_interruption_checkpoint();
        let mut state = self
            .state
            .lock()
            .expect("vthread condition-variable state poisoned");
        let waiter_id = state.next_id;
        state.next_id += 1;
        state.waiters.push_back(ConditionWaiter {
            id: waiter_id,
            participant: participant.clone(),
            waiting_since: Instant::now(),
            signaled: false,
        });
        state.telemetry.waits += 1;
        state.telemetry.max_waiters = state.telemetry.max_waiters.max(state.waiters.len());
        std::mem::forget(guard);
        mutex.unlock_internal();
        while !condition_waiter_signaled(&state.waiters, waiter_id) {
            state = match wait_interruptibly(&self.condvar, state, checkpoint.as_ref()) {
                Ok(state) => state,
                Err((mut state, error)) => {
                    remove_condition_waiter(&mut state.waiters, waiter_id);
                    drop(state);
                    self.condvar.notify_all();
                    return Err(error);
                }
            };
        }
        remove_condition_waiter(&mut state.waiters, waiter_id);
        drop(state);
        mutex.lock_with_participant_interruptible(participant, checkpoint.as_ref())
    }
}

impl Default for VThreadConditionVariable {
    fn default() -> Self {
        Self::new()
    }
}

fn condition_waiter_signaled(waiters: &VecDeque<ConditionWaiter>, waiter_id: u64) -> bool {
    waiters
        .iter()
        .find(|waiter| waiter.id == waiter_id)
        .map(|waiter| waiter.signaled)
        .unwrap_or(false)
}

fn remove_condition_waiter(waiters: &mut VecDeque<ConditionWaiter>, waiter_id: u64) {
    let position = waiters
        .iter()
        .position(|waiter| waiter.id == waiter_id)
        .expect("condition waiter should remain registered until wake or interruption recovery");
    waiters.remove(position);
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VThreadRwLockWaitKind {
    Read,
    Write,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VThreadRwLockWaiterSnapshot {
    pub ticket: u64,
    pub kind: VThreadRwLockWaitKind,
    pub participant: SyncParticipant,
    pub waiting_for: Duration,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct VThreadRwLockTelemetry {
    pub read_acquisitions: usize,
    pub write_acquisitions: usize,
    pub contended_reads: usize,
    pub contended_writes: usize,
    pub releases: usize,
    pub max_waiters: usize,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct VThreadRwLockSnapshot {
    pub resource_id: usize,
    pub active_readers: usize,
    pub readers: Vec<SyncParticipant>,
    pub writer: Option<SyncParticipant>,
    pub writer_held_for: Option<Duration>,
    pub waiting: Vec<VThreadRwLockWaiterSnapshot>,
    pub telemetry: VThreadRwLockTelemetry,
}

#[derive(Clone, Debug)]
struct RwWaiter {
    ticket: u64,
    kind: VThreadRwLockWaitKind,
    participant: SyncParticipant,
    waiting_since: Instant,
}

#[derive(Default)]
struct RwLockState {
    next_ticket: u64,
    active_readers: usize,
    readers: Vec<SyncParticipant>,
    writer: Option<SyncParticipant>,
    writer_since: Option<Instant>,
    waiters: VecDeque<RwWaiter>,
    telemetry: VThreadRwLockTelemetry,
}

pub struct VThreadRwLock<T> {
    id: usize,
    state: Mutex<RwLockState>,
    condvar: Condvar,
    value: UnsafeCell<T>,
}

impl<T> VThreadRwLock<T> {
    pub fn new(value: T) -> Self {
        Self {
            id: next_sync_resource_id(),
            state: Mutex::new(RwLockState::default()),
            condvar: Condvar::new(),
            value: UnsafeCell::new(value),
        }
    }

    pub fn read(&self) -> VThreadReadGuard<'_, T> {
        let participant = current_participant();
        let mut state = self.state.lock().expect("vthread rwlock state poisoned");
        let ticket = state.next_ticket;
        state.next_ticket += 1;
        state.waiters.push_back(RwWaiter {
            ticket,
            kind: VThreadRwLockWaitKind::Read,
            participant: participant.clone(),
            waiting_since: Instant::now(),
        });
        state.telemetry.max_waiters = state.telemetry.max_waiters.max(state.waiters.len());
        let mut waited = false;
        while !can_grant_read(&state, ticket) {
            waited = true;
            state = self
                .condvar
                .wait(state)
                .expect("vthread rwlock state poisoned while waiting for read");
        }
        remove_rw_waiter(&mut state.waiters, ticket);
        state.active_readers += 1;
        state.readers.push(participant.clone());
        state.telemetry.read_acquisitions += 1;
        if waited {
            state.telemetry.contended_reads += 1;
        }
        let wake_more_readers = state
            .waiters
            .front()
            .map(|waiter| waiter.kind == VThreadRwLockWaitKind::Read)
            .unwrap_or(false);
        drop(state);
        if wake_more_readers {
            self.condvar.notify_all();
        }
        VThreadReadGuard {
            lock: self,
            participant,
            _not_send: PhantomData,
        }
    }

    pub fn read_interruptible(&self) -> VThreadResult<VThreadReadGuard<'_, T>> {
        let participant = current_participant();
        let checkpoint = current_vthread_interruption_checkpoint();
        let mut state = self.state.lock().expect("vthread rwlock state poisoned");
        let ticket = state.next_ticket;
        state.next_ticket += 1;
        state.waiters.push_back(RwWaiter {
            ticket,
            kind: VThreadRwLockWaitKind::Read,
            participant: participant.clone(),
            waiting_since: Instant::now(),
        });
        state.telemetry.max_waiters = state.telemetry.max_waiters.max(state.waiters.len());
        let mut waited = false;
        while !can_grant_read(&state, ticket) {
            waited = true;
            state = match wait_interruptibly(&self.condvar, state, checkpoint.as_ref()) {
                Ok(state) => state,
                Err((mut state, error)) => {
                    remove_rw_waiter(&mut state.waiters, ticket);
                    self.condvar.notify_all();
                    return Err(error);
                }
            };
        }
        remove_rw_waiter(&mut state.waiters, ticket);
        state.active_readers += 1;
        state.readers.push(participant.clone());
        state.telemetry.read_acquisitions += 1;
        if waited {
            state.telemetry.contended_reads += 1;
        }
        let wake_more_readers = state
            .waiters
            .front()
            .map(|waiter| waiter.kind == VThreadRwLockWaitKind::Read)
            .unwrap_or(false);
        drop(state);
        if wake_more_readers {
            self.condvar.notify_all();
        }
        Ok(VThreadReadGuard {
            lock: self,
            participant,
            _not_send: PhantomData,
        })
    }

    pub fn try_read(&self) -> Option<VThreadReadGuard<'_, T>> {
        let participant = current_participant();
        let mut state = self.state.lock().expect("vthread rwlock state poisoned");
        if state.writer.is_some() || !state.waiters.is_empty() {
            return None;
        }
        state.active_readers += 1;
        state.readers.push(participant.clone());
        state.telemetry.read_acquisitions += 1;
        Some(VThreadReadGuard {
            lock: self,
            participant,
            _not_send: PhantomData,
        })
    }

    pub fn write(&self) -> VThreadWriteGuard<'_, T> {
        let participant = current_participant();
        let mut state = self.state.lock().expect("vthread rwlock state poisoned");
        let ticket = state.next_ticket;
        state.next_ticket += 1;
        state.waiters.push_back(RwWaiter {
            ticket,
            kind: VThreadRwLockWaitKind::Write,
            participant: participant.clone(),
            waiting_since: Instant::now(),
        });
        state.telemetry.max_waiters = state.telemetry.max_waiters.max(state.waiters.len());
        let mut waited = false;
        while state.writer.is_some()
            || state.active_readers > 0
            || state
                .waiters
                .front()
                .map(|waiter| waiter.ticket != ticket)
                .unwrap_or(true)
        {
            waited = true;
            state = self
                .condvar
                .wait(state)
                .expect("vthread rwlock state poisoned while waiting for write");
        }
        state.waiters.pop_front();
        state.writer = Some(participant.clone());
        state.writer_since = Some(Instant::now());
        state.telemetry.write_acquisitions += 1;
        if waited {
            state.telemetry.contended_writes += 1;
        }
        VThreadWriteGuard {
            lock: self,
            _not_send: PhantomData,
        }
    }

    pub fn write_interruptible(&self) -> VThreadResult<VThreadWriteGuard<'_, T>> {
        let participant = current_participant();
        let checkpoint = current_vthread_interruption_checkpoint();
        let mut state = self.state.lock().expect("vthread rwlock state poisoned");
        let ticket = state.next_ticket;
        state.next_ticket += 1;
        state.waiters.push_back(RwWaiter {
            ticket,
            kind: VThreadRwLockWaitKind::Write,
            participant: participant.clone(),
            waiting_since: Instant::now(),
        });
        state.telemetry.max_waiters = state.telemetry.max_waiters.max(state.waiters.len());
        let mut waited = false;
        while state.writer.is_some()
            || state.active_readers > 0
            || state
                .waiters
                .front()
                .map(|waiter| waiter.ticket != ticket)
                .unwrap_or(true)
        {
            waited = true;
            state = match wait_interruptibly(&self.condvar, state, checkpoint.as_ref()) {
                Ok(state) => state,
                Err((mut state, error)) => {
                    remove_rw_waiter(&mut state.waiters, ticket);
                    self.condvar.notify_all();
                    return Err(error);
                }
            };
        }
        state.waiters.pop_front();
        state.writer = Some(participant.clone());
        state.writer_since = Some(Instant::now());
        state.telemetry.write_acquisitions += 1;
        if waited {
            state.telemetry.contended_writes += 1;
        }
        Ok(VThreadWriteGuard {
            lock: self,
            _not_send: PhantomData,
        })
    }

    pub fn try_write(&self) -> Option<VThreadWriteGuard<'_, T>> {
        let participant = current_participant();
        let mut state = self.state.lock().expect("vthread rwlock state poisoned");
        if state.writer.is_some() || state.active_readers > 0 || !state.waiters.is_empty() {
            return None;
        }
        state.writer = Some(participant.clone());
        state.writer_since = Some(Instant::now());
        state.telemetry.write_acquisitions += 1;
        Some(VThreadWriteGuard {
            lock: self,
            _not_send: PhantomData,
        })
    }

    pub fn snapshot(&self) -> VThreadRwLockSnapshot {
        let state = self.state.lock().expect("vthread rwlock state poisoned");
        let now = Instant::now();
        VThreadRwLockSnapshot {
            resource_id: self.id,
            active_readers: state.active_readers,
            readers: state.readers.clone(),
            writer: state.writer.clone(),
            writer_held_for: state
                .writer_since
                .map(|since| now.saturating_duration_since(since)),
            waiting: state
                .waiters
                .iter()
                .map(|waiter| VThreadRwLockWaiterSnapshot {
                    ticket: waiter.ticket,
                    kind: waiter.kind,
                    participant: waiter.participant.clone(),
                    waiting_for: now.saturating_duration_since(waiter.waiting_since),
                })
                .collect(),
            telemetry: state.telemetry,
        }
    }

    pub fn telemetry(&self) -> VThreadRwLockTelemetry {
        self.snapshot().telemetry
    }

    fn release_read(&self, participant: &SyncParticipant) {
        let mut state = self.state.lock().expect("vthread rwlock state poisoned");
        if state.active_readers > 0 {
            state.active_readers -= 1;
        }
        if let Some(position) = state.readers.iter().position(|owner| owner == participant) {
            state.readers.remove(position);
        }
        state.telemetry.releases += 1;
        self.condvar.notify_all();
    }

    fn release_write(&self) {
        let mut state = self.state.lock().expect("vthread rwlock state poisoned");
        state.writer = None;
        state.writer_since = None;
        state.telemetry.releases += 1;
        self.condvar.notify_all();
    }
}

unsafe impl<T: Send> Send for VThreadRwLock<T> {}
unsafe impl<T: Send + Sync> Sync for VThreadRwLock<T> {}

pub struct VThreadReadGuard<'a, T> {
    lock: &'a VThreadRwLock<T>,
    participant: SyncParticipant,
    _not_send: PhantomData<*mut ()>,
}

impl<T> Deref for VThreadReadGuard<'_, T> {
    type Target = T;

    fn deref(&self) -> &Self::Target {
        unsafe { &*self.lock.value.get() }
    }
}

impl<T> Drop for VThreadReadGuard<'_, T> {
    fn drop(&mut self) {
        self.lock.release_read(&self.participant);
    }
}

pub struct VThreadWriteGuard<'a, T> {
    lock: &'a VThreadRwLock<T>,
    _not_send: PhantomData<*mut ()>,
}

impl<T> Deref for VThreadWriteGuard<'_, T> {
    type Target = T;

    fn deref(&self) -> &Self::Target {
        unsafe { &*self.lock.value.get() }
    }
}

impl<T> DerefMut for VThreadWriteGuard<'_, T> {
    fn deref_mut(&mut self) -> &mut Self::Target {
        unsafe { &mut *self.lock.value.get() }
    }
}

impl<T> Drop for VThreadWriteGuard<'_, T> {
    fn drop(&mut self) {
        self.lock.release_write();
    }
}

fn can_grant_read(state: &RwLockState, ticket: u64) -> bool {
    if state.writer.is_some() {
        return false;
    }
    for waiter in &state.waiters {
        if waiter.ticket == ticket {
            return true;
        }
        if waiter.kind == VThreadRwLockWaitKind::Write {
            return false;
        }
    }
    false
}

fn remove_rw_waiter(waiters: &mut VecDeque<RwWaiter>, ticket: u64) {
    let position = waiters
        .iter()
        .position(|waiter| waiter.ticket == ticket)
        .expect("rwlock waiter should remain queued until acquisition");
    waiters.remove(position);
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct VThreadSemaphoreTelemetry {
    pub acquisitions: usize,
    pub contended_acquisitions: usize,
    pub releases: usize,
    pub max_waiters: usize,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct VThreadSemaphoreSnapshot {
    pub resource_id: usize,
    pub available_permits: usize,
    pub checked_out_permits: usize,
    pub waiting: Vec<SyncWaiterSnapshot>,
    pub telemetry: VThreadSemaphoreTelemetry,
}

#[derive(Clone, Debug)]
struct SemaphoreWaiter {
    participant: SyncParticipant,
    waiting_since: Instant,
}

#[derive(Default)]
struct SemaphoreState {
    permits: usize,
    checked_out_permits: usize,
    next_ticket: u64,
    serving_ticket: u64,
    waiters: BTreeMap<u64, SemaphoreWaiter>,
    telemetry: VThreadSemaphoreTelemetry,
}

pub struct VThreadSemaphore {
    id: usize,
    state: Mutex<SemaphoreState>,
    condvar: Condvar,
}

impl VThreadSemaphore {
    pub fn new(permits: usize) -> Self {
        Self {
            id: next_sync_resource_id(),
            state: Mutex::new(SemaphoreState {
                permits,
                ..SemaphoreState::default()
            }),
            condvar: Condvar::new(),
        }
    }

    pub fn acquire(&self) -> VThreadSemaphorePermit<'_> {
        let participant = current_participant();
        let mut state = self.state.lock().expect("vthread semaphore state poisoned");
        let ticket = state.next_ticket;
        state.next_ticket += 1;
        state.waiters.insert(
            ticket,
            SemaphoreWaiter {
                participant: participant.clone(),
                waiting_since: Instant::now(),
            },
        );
        state.telemetry.max_waiters = state.telemetry.max_waiters.max(state.waiters.len());
        let mut waited = false;
        while state.permits == 0 || ticket != state.serving_ticket {
            waited = true;
            state = self
                .condvar
                .wait(state)
                .expect("vthread semaphore state poisoned while waiting");
        }
        state.waiters.remove(&ticket);
        state.permits -= 1;
        state.checked_out_permits += 1;
        state.serving_ticket += 1;
        state.telemetry.acquisitions += 1;
        if waited {
            state.telemetry.contended_acquisitions += 1;
        }
        VThreadSemaphorePermit {
            semaphore: self,
            released: false,
            _not_send: PhantomData,
        }
    }

    pub fn acquire_interruptible(&self) -> VThreadResult<VThreadSemaphorePermit<'_>> {
        let participant = current_participant();
        let checkpoint = current_vthread_interruption_checkpoint();
        let mut state = self.state.lock().expect("vthread semaphore state poisoned");
        let ticket = state.next_ticket;
        state.next_ticket += 1;
        state.waiters.insert(
            ticket,
            SemaphoreWaiter {
                participant: participant.clone(),
                waiting_since: Instant::now(),
            },
        );
        state.telemetry.max_waiters = state.telemetry.max_waiters.max(state.waiters.len());
        let mut waited = false;
        while state.permits == 0 || ticket != state.serving_ticket {
            waited = true;
            state = match wait_interruptibly(&self.condvar, state, checkpoint.as_ref()) {
                Ok(state) => state,
                Err((mut state, error)) => {
                    state.waiters.remove(&ticket);
                    self.condvar.notify_all();
                    return Err(error);
                }
            };
        }
        state.waiters.remove(&ticket);
        state.permits -= 1;
        state.checked_out_permits += 1;
        state.serving_ticket += 1;
        state.telemetry.acquisitions += 1;
        if waited {
            state.telemetry.contended_acquisitions += 1;
        }
        Ok(VThreadSemaphorePermit {
            semaphore: self,
            released: false,
            _not_send: PhantomData,
        })
    }

    pub fn try_acquire(&self) -> Option<VThreadSemaphorePermit<'_>> {
        let mut state = self.state.lock().expect("vthread semaphore state poisoned");
        if state.permits == 0 || !state.waiters.is_empty() {
            return None;
        }
        state.permits -= 1;
        state.checked_out_permits += 1;
        state.next_ticket += 1;
        state.serving_ticket += 1;
        state.telemetry.acquisitions += 1;
        Some(VThreadSemaphorePermit {
            semaphore: self,
            released: false,
            _not_send: PhantomData,
        })
    }

    pub fn release(&self, permits: usize) {
        if permits == 0 {
            return;
        }
        let mut state = self.state.lock().expect("vthread semaphore state poisoned");
        state.permits += permits;
        state.telemetry.releases += permits;
        self.condvar.notify_all();
    }

    pub fn available_permits(&self) -> usize {
        self.snapshot().available_permits
    }

    pub fn snapshot(&self) -> VThreadSemaphoreSnapshot {
        let state = self.state.lock().expect("vthread semaphore state poisoned");
        let now = Instant::now();
        VThreadSemaphoreSnapshot {
            resource_id: self.id,
            available_permits: state.permits,
            checked_out_permits: state.checked_out_permits,
            waiting: state
                .waiters
                .iter()
                .map(|(ticket, waiter)| SyncWaiterSnapshot {
                    ticket: *ticket,
                    participant: waiter.participant.clone(),
                    waiting_for: now.saturating_duration_since(waiter.waiting_since),
                })
                .collect(),
            telemetry: state.telemetry,
        }
    }

    pub fn telemetry(&self) -> VThreadSemaphoreTelemetry {
        self.snapshot().telemetry
    }

    fn release_guard_permit(&self) {
        let mut state = self.state.lock().expect("vthread semaphore state poisoned");
        state.permits += 1;
        if state.checked_out_permits > 0 {
            state.checked_out_permits -= 1;
        }
        state.telemetry.releases += 1;
        self.condvar.notify_all();
    }
}

pub struct VThreadSemaphorePermit<'a> {
    semaphore: &'a VThreadSemaphore,
    released: bool,
    _not_send: PhantomData<*mut ()>,
}

impl Drop for VThreadSemaphorePermit<'_> {
    fn drop(&mut self) {
        if !self.released {
            self.semaphore.release_guard_permit();
            self.released = true;
        }
    }
}
