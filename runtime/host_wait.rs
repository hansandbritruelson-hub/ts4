use super::sync::{SyncParticipant, current_participant};
use super::vthread::{
    VThread, VThreadResult, VThreadShutdownObserver, current_vthread_interruption_checkpoint,
};
use std::collections::BTreeMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

static NEXT_HOST_WAIT_RESOURCE_ID: AtomicUsize = AtomicUsize::new(1);
const INTERRUPTIBLE_WAIT_POLL_INTERVAL: Duration = Duration::from_millis(10);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HostWaitKind {
    ForeignCall,
    AddonShim,
    HostIo,
    HostCallback,
}

impl HostWaitKind {
    pub const fn default_work_class(self) -> &'static str {
        match self {
            Self::ForeignCall => "foreign-call-wait",
            Self::AddonShim => "addon-shim-wait",
            Self::HostIo => "host-io-wait",
            Self::HostCallback => "host-callback",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HostWaitSite {
    pub kind: HostWaitKind,
    pub detail: &'static str,
    pub transitions_to_native_safe: bool,
    pub interruptible: bool,
}

impl HostWaitSite {
    pub const fn new(kind: HostWaitKind, detail: &'static str) -> Self {
        Self {
            kind,
            detail,
            transitions_to_native_safe: false,
            interruptible: false,
        }
    }

    pub const fn with_native_safe(mut self, transitions_to_native_safe: bool) -> Self {
        self.transitions_to_native_safe = transitions_to_native_safe;
        self
    }

    pub const fn with_interruptible(mut self, interruptible: bool) -> Self {
        self.interruptible = interruptible;
        self
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct HostWaitOwner {
    pub vthread_id: Option<usize>,
    pub vthread_name: Option<String>,
}

impl HostWaitOwner {
    pub fn for_vthread(vthread: &VThread) -> Self {
        Self {
            vthread_id: Some(vthread.id()),
            vthread_name: vthread.name(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct HostWaiter {
    participant: SyncParticipant,
    waiting_since: Instant,
    notified: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HostWaitOutcome {
    Notified,
    TimedOut,
}

#[derive(Default)]
struct HostWaitState {
    next_ticket: u64,
    waiters: BTreeMap<u64, HostWaiter>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HostWaitWaiterSnapshot {
    pub ticket: u64,
    pub participant: SyncParticipant,
    pub waiting_for: Duration,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HostWaitSnapshot {
    pub resource_id: usize,
    pub site: HostWaitSite,
    pub owner: HostWaitOwner,
    pub waiting: Vec<HostWaitWaiterSnapshot>,
}

pub struct HostWaitResource {
    id: usize,
    site: HostWaitSite,
    owner: HostWaitOwner,
    state: Mutex<HostWaitState>,
    condvar: Condvar,
}

impl HostWaitResource {
    pub fn new(site: HostWaitSite) -> Self {
        Self::with_owner(site, HostWaitOwner::default())
    }

    pub fn with_vthread_owner(site: HostWaitSite, owner: &VThread) -> Arc<Self> {
        let resource = Arc::new(Self::with_owner(site, HostWaitOwner::for_vthread(owner)));
        let observer: Arc<dyn VThreadShutdownObserver> = resource.clone();
        owner.register_shutdown_observer(Arc::downgrade(&observer));
        resource
    }

    pub fn with_owner(site: HostWaitSite, owner: HostWaitOwner) -> Self {
        Self {
            id: NEXT_HOST_WAIT_RESOURCE_ID.fetch_add(1, Ordering::Relaxed),
            site,
            owner,
            state: Mutex::new(HostWaitState::default()),
            condvar: Condvar::new(),
        }
    }

    pub fn site(&self) -> HostWaitSite {
        self.site
    }

    pub fn begin_wait(&self) -> HostWaitGuard<'_> {
        self.begin_wait_with_participant(current_participant())
    }

    pub fn begin_wait_with_participant(&self, participant: SyncParticipant) -> HostWaitGuard<'_> {
        let mut state = self.state.lock().expect("host wait state mutex poisoned");
        let ticket = state.next_ticket;
        state.next_ticket += 1;
        state.waiters.insert(
            ticket,
            HostWaiter {
                participant,
                waiting_since: Instant::now(),
                notified: false,
            },
        );
        HostWaitGuard {
            resource: self,
            ticket,
        }
    }

    pub fn wait(&self) -> VThreadResult<()> {
        self.wait_with_participant(current_participant())
    }

    pub fn wait_with_participant(&self, participant: SyncParticipant) -> VThreadResult<()> {
        self.wait_internal(participant, None).map(|_| ())
    }

    pub fn wait_timeout(&self, timeout: Duration) -> VThreadResult<HostWaitOutcome> {
        self.wait_timeout_with_participant(current_participant(), timeout)
    }

    pub fn wait_timeout_with_participant(
        &self,
        participant: SyncParticipant,
        timeout: Duration,
    ) -> VThreadResult<HostWaitOutcome> {
        self.wait_internal(participant, Some(timeout))
    }

    fn wait_internal(
        &self,
        participant: SyncParticipant,
        timeout: Option<Duration>,
    ) -> VThreadResult<HostWaitOutcome> {
        let checkpoint = self
            .site
            .interruptible
            .then(current_vthread_interruption_checkpoint)
            .flatten();
        let deadline = timeout.map(|duration| Instant::now() + duration);
        let mut state = self.state.lock().expect("host wait state mutex poisoned");
        let ticket = register_waiter(&mut state, participant);

        loop {
            if state
                .waiters
                .get(&ticket)
                .is_some_and(|waiter| waiter.notified)
            {
                state.waiters.remove(&ticket);
                return Ok(HostWaitOutcome::Notified);
            }

            if let Some(deadline) = deadline {
                if Instant::now() >= deadline {
                    state.waiters.remove(&ticket);
                    return Ok(HostWaitOutcome::TimedOut);
                }
            }

            if let Some(checkpoint) = checkpoint.as_ref() {
                if let Err(error) = checkpoint.check() {
                    state.waiters.remove(&ticket);
                    self.condvar.notify_all();
                    return Err(error);
                }
                let poll_duration = interruptible_wait_duration(deadline);
                let (next_state, _) = self
                    .condvar
                    .wait_timeout(state, poll_duration)
                    .expect("host wait state mutex poisoned while waiting");
                state = next_state;
            } else if let Some(deadline) = deadline {
                let wait_duration = deadline.saturating_duration_since(Instant::now());
                let (next_state, _) = self
                    .condvar
                    .wait_timeout(state, wait_duration)
                    .expect("host wait state mutex poisoned while waiting");
                state = next_state;
            } else {
                state = self
                    .condvar
                    .wait(state)
                    .expect("host wait state mutex poisoned while waiting");
            }
        }
    }

    pub fn notify_one(&self) -> bool {
        let mut state = self.state.lock().expect("host wait state mutex poisoned");
        let Some((_, waiter)) = state
            .waiters
            .iter_mut()
            .find(|(_, waiter)| !waiter.notified)
        else {
            return false;
        };
        waiter.notified = true;
        self.condvar.notify_all();
        true
    }

    pub fn notify_all(&self) -> usize {
        let mut state = self.state.lock().expect("host wait state mutex poisoned");
        let mut notified = 0;
        for waiter in state.waiters.values_mut() {
            if !waiter.notified {
                waiter.notified = true;
                notified += 1;
            }
        }
        if notified != 0 {
            self.condvar.notify_all();
        }
        notified
    }

    pub fn snapshot(&self) -> HostWaitSnapshot {
        let state = self.state.lock().expect("host wait state mutex poisoned");
        let now = Instant::now();
        HostWaitSnapshot {
            resource_id: self.id,
            site: self.site,
            owner: self.owner.clone(),
            waiting: state
                .waiters
                .iter()
                .filter(|(_, waiter)| !waiter.notified)
                .map(|(ticket, waiter)| HostWaitWaiterSnapshot {
                    ticket: *ticket,
                    participant: waiter.participant.clone(),
                    waiting_for: now.saturating_duration_since(waiter.waiting_since),
                })
                .collect(),
        }
    }

    fn end_wait(&self, ticket: u64) {
        let mut state = self.state.lock().expect("host wait state mutex poisoned");
        state.waiters.remove(&ticket);
    }
}

fn register_waiter(state: &mut HostWaitState, participant: SyncParticipant) -> u64 {
    let ticket = state.next_ticket;
    state.next_ticket += 1;
    state.waiters.insert(
        ticket,
        HostWaiter {
            participant,
            waiting_since: Instant::now(),
            notified: false,
        },
    );
    ticket
}

fn interruptible_wait_duration(deadline: Option<Instant>) -> Duration {
    match deadline {
        Some(deadline) => deadline
            .saturating_duration_since(Instant::now())
            .min(INTERRUPTIBLE_WAIT_POLL_INTERVAL),
        None => INTERRUPTIBLE_WAIT_POLL_INTERVAL,
    }
}

pub struct HostWaitGuard<'a> {
    resource: &'a HostWaitResource,
    ticket: u64,
}

impl Drop for HostWaitGuard<'_> {
    fn drop(&mut self) {
        self.resource.end_wait(self.ticket);
    }
}

impl VThreadShutdownObserver for HostWaitResource {
    fn owner_shutting_down(&self, _reason: Option<String>) {
        self.condvar.notify_all();
    }
}
