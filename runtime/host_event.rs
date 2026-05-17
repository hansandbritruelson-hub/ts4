use super::host_wait::{
    HostWaitKind, HostWaitOwner, HostWaitResource, HostWaitSite, HostWaitSnapshot,
};
use super::vthread::{VThread, VThreadShutdownObserver};
use std::fmt;
use std::io;
use std::sync::Arc;
use std::sync::Mutex;
use std::time::{Duration, Instant};

#[cfg(any(unix, windows))]
use std::collections::BTreeMap;
#[cfg(windows)]
use std::ffi::c_void;
#[cfg(unix)]
use std::os::fd::RawFd;
#[cfg(windows)]
use std::os::windows::io::RawHandle;
#[cfg(windows)]
use std::sync::atomic::{AtomicU32, Ordering};

const HOST_EVENT_WAKE_TOKEN_RAW: u64 = u64::MAX;
#[cfg(windows)]
const IOCP_POSTED_EVENT_SENTINEL_RAW: usize = 1;
#[cfg(windows)]
const WAIT_TIMEOUT_ERROR: i32 = 258;
pub const HOST_EVENT_POLL_LATENCY_BUCKET_UPPER_BOUNDS_NS: [u64; 12] = [
    50_000,
    100_000,
    250_000,
    500_000,
    1_000_000,
    2_000_000,
    5_000_000,
    10_000_000,
    50_000_000,
    100_000_000,
    250_000_000,
    1_000_000_000,
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HostEventBackendKind {
    Kqueue,
    Epoll,
    Iocp,
}

impl HostEventBackendKind {
    pub const fn platform_default() -> Self {
        #[cfg(any(
            target_os = "macos",
            target_os = "ios",
            target_os = "freebsd",
            target_os = "openbsd",
            target_os = "netbsd",
            target_os = "dragonfly"
        ))]
        {
            Self::Kqueue
        }

        #[cfg(any(target_os = "linux", target_os = "android"))]
        {
            Self::Epoll
        }

        #[cfg(windows)]
        {
            Self::Iocp
        }

        #[cfg(not(any(
            target_os = "macos",
            target_os = "ios",
            target_os = "freebsd",
            target_os = "openbsd",
            target_os = "netbsd",
            target_os = "dragonfly",
            target_os = "linux",
            target_os = "android",
            windows
        )))]
        {
            Self::Epoll
        }
    }
}

impl fmt::Display for HostEventBackendKind {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Kqueue => formatter.write_str("kqueue"),
            Self::Epoll => formatter.write_str("epoll"),
            Self::Iocp => formatter.write_str("IOCP"),
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct HostEventToken(u64);

impl HostEventToken {
    pub const fn new(raw: u64) -> Self {
        Self(raw)
    }

    pub const fn raw(self) -> u64 {
        self.0
    }

    const fn wake() -> Self {
        Self(HOST_EVENT_WAKE_TOKEN_RAW)
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct HostEventInterest {
    pub readable: bool,
    pub writable: bool,
    pub one_shot: bool,
}

impl HostEventInterest {
    pub const fn readable() -> Self {
        Self {
            readable: true,
            writable: false,
            one_shot: false,
        }
    }

    pub const fn writable() -> Self {
        Self {
            readable: false,
            writable: true,
            one_shot: false,
        }
    }

    pub const fn read_write() -> Self {
        Self {
            readable: true,
            writable: true,
            one_shot: false,
        }
    }

    pub const fn with_one_shot(mut self, one_shot: bool) -> Self {
        self.one_shot = one_shot;
        self
    }

    fn validate(self) -> io::Result<()> {
        if !self.readable && !self.writable {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "host event interest must request readability and/or writability",
            ));
        }
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct HostEvent {
    pub token: HostEventToken,
    pub readable: bool,
    pub writable: bool,
    pub wake: bool,
    pub eof: bool,
    pub error_code: Option<i32>,
}

impl HostEvent {
    pub fn is_wake(self) -> bool {
        self.wake
    }

    pub fn has_error(self) -> bool {
        self.error_code.is_some()
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct HostEventLatencyHistogram {
    samples: u64,
    total_ns: u128,
    max_ns: u64,
    bucket_counts: [u64; HOST_EVENT_POLL_LATENCY_BUCKET_UPPER_BOUNDS_NS.len() + 1],
}

impl HostEventLatencyHistogram {
    pub fn samples(&self) -> u64 {
        self.samples
    }

    pub fn total_ns(&self) -> u128 {
        self.total_ns
    }

    pub fn max(&self) -> Duration {
        Duration::from_nanos(self.max_ns)
    }

    pub fn bucket_counts(
        &self,
    ) -> &[u64; HOST_EVENT_POLL_LATENCY_BUCKET_UPPER_BOUNDS_NS.len() + 1] {
        &self.bucket_counts
    }

    fn record(&mut self, duration: Duration) {
        let duration_ns = u64::try_from(duration.as_nanos())
            .expect("host event latency histogram duration overflowed u64 nanos");
        self.samples = self
            .samples
            .checked_add(1)
            .expect("host event latency histogram sample counter overflowed");
        self.total_ns = self
            .total_ns
            .checked_add(u128::from(duration_ns))
            .expect("host event latency histogram total duration overflowed");
        self.max_ns = self.max_ns.max(duration_ns);
        let bucket_index = HOST_EVENT_POLL_LATENCY_BUCKET_UPPER_BOUNDS_NS
            .iter()
            .position(|upper_bound| duration_ns <= *upper_bound)
            .unwrap_or(HOST_EVENT_POLL_LATENCY_BUCKET_UPPER_BOUNDS_NS.len());
        self.bucket_counts[bucket_index] = self.bucket_counts[bucket_index]
            .checked_add(1)
            .expect("host event latency histogram bucket counter overflowed");
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct HostEventTelemetrySnapshot {
    pub wake_requests: u64,
    pub poll_calls: u64,
    pub poll_errors: u64,
    pub empty_polls: u64,
    pub total_ready_events: u64,
    pub readable_events: u64,
    pub writable_events: u64,
    pub wake_events: u64,
    pub eof_events: u64,
    pub error_events: u64,
    pub current_registration_depth: usize,
    pub max_registration_depth: usize,
    pub last_ready_events_per_poll: usize,
    pub max_ready_events_per_poll: usize,
    pub last_poll_latency: Duration,
    pub max_poll_latency: Duration,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct HostEventTelemetry {
    pub snapshot: HostEventTelemetrySnapshot,
    pub poll_latency: HostEventLatencyHistogram,
}

impl HostEventTelemetry {
    fn record_wake_request(&mut self) {
        self.snapshot.wake_requests = self
            .snapshot
            .wake_requests
            .checked_add(1)
            .expect("host event wake counter overflowed");
    }

    fn record_registration_depth(&mut self, depth: usize) {
        self.snapshot.current_registration_depth = depth;
        self.snapshot.max_registration_depth = self.snapshot.max_registration_depth.max(depth);
    }

    fn record_poll_result(&mut self, duration: Duration, events: &[HostEvent]) {
        self.snapshot.poll_calls = self
            .snapshot
            .poll_calls
            .checked_add(1)
            .expect("host event poll counter overflowed");
        self.snapshot.last_poll_latency = duration;
        self.snapshot.max_poll_latency = self.snapshot.max_poll_latency.max(duration);
        self.poll_latency.record(duration);

        self.snapshot.last_ready_events_per_poll = events.len();
        self.snapshot.max_ready_events_per_poll =
            self.snapshot.max_ready_events_per_poll.max(events.len());
        self.snapshot.total_ready_events = self
            .snapshot
            .total_ready_events
            .checked_add(
                u64::try_from(events.len()).expect("ready event count should fit into u64"),
            )
            .expect("host event ready-event counter overflowed");
        if events.is_empty() {
            self.snapshot.empty_polls = self
                .snapshot
                .empty_polls
                .checked_add(1)
                .expect("host event empty-poll counter overflowed");
        }

        for event in events {
            if event.readable {
                self.snapshot.readable_events = self
                    .snapshot
                    .readable_events
                    .checked_add(1)
                    .expect("host event readable counter overflowed");
            }
            if event.writable {
                self.snapshot.writable_events = self
                    .snapshot
                    .writable_events
                    .checked_add(1)
                    .expect("host event writable counter overflowed");
            }
            if event.wake {
                self.snapshot.wake_events = self
                    .snapshot
                    .wake_events
                    .checked_add(1)
                    .expect("host event wake-event counter overflowed");
            }
            if event.eof {
                self.snapshot.eof_events = self
                    .snapshot
                    .eof_events
                    .checked_add(1)
                    .expect("host event eof counter overflowed");
            }
            if event.error_code.is_some() {
                self.snapshot.error_events = self
                    .snapshot
                    .error_events
                    .checked_add(1)
                    .expect("host event error counter overflowed");
            }
        }
    }

    fn record_poll_error(&mut self, duration: Duration) {
        self.snapshot.poll_calls = self
            .snapshot
            .poll_calls
            .checked_add(1)
            .expect("host event poll counter overflowed");
        self.snapshot.poll_errors = self
            .snapshot
            .poll_errors
            .checked_add(1)
            .expect("host event poll-error counter overflowed");
        self.snapshot.last_poll_latency = duration;
        self.snapshot.max_poll_latency = self.snapshot.max_poll_latency.max(duration);
        self.snapshot.last_ready_events_per_poll = 0;
        self.poll_latency.record(duration);
    }
}

#[cfg(unix)]
#[derive(Clone, Copy, Debug)]
struct RegisteredFd {
    fd: RawFd,
    interest: HostEventInterest,
}

#[cfg(windows)]
#[derive(Clone, Copy, Debug)]
struct RegisteredHandle {
    handle: usize,
    interest: HostEventInterest,
}

#[cfg(unix)]
fn validate_registration_request(
    token: HostEventToken,
    fd: RawFd,
    interest: HostEventInterest,
    wake_token: HostEventToken,
) -> io::Result<()> {
    interest.validate()?;
    if fd < 0 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("host event fd {fd} must be non-negative"),
        ));
    }
    if token == wake_token {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "host event token collides with the reserved wake token",
        ));
    }
    Ok(())
}

#[cfg(windows)]
fn validate_handle_registration_request(
    token: HostEventToken,
    handle: RawHandle,
    interest: HostEventInterest,
    wake_token: HostEventToken,
) -> io::Result<()> {
    interest.validate()?;
    if handle.is_null() || handle == invalid_handle_value() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "host event handle must be a valid overlapped I/O handle",
        ));
    }
    if token == wake_token {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "host event token collides with the reserved wake token",
        ));
    }
    Ok(())
}

#[derive(Clone)]
pub struct HostEventPoller {
    inner: Arc<HostEventPollerInner>,
}

struct HostEventPollerInner {
    backend: HostEventBackendKind,
    wait_resource: Arc<HostWaitResource>,
    telemetry: Mutex<HostEventTelemetry>,
    platform: PlatformHostEventPoller,
}

impl HostEventPoller {
    pub fn new(detail: &'static str) -> io::Result<Self> {
        Self::with_wait_resource(Arc::new(HostWaitResource::with_owner(
            Self::wait_site(detail),
            HostWaitOwner::default(),
        )))
    }

    pub fn with_vthread_owner(detail: &'static str, owner: &VThread) -> io::Result<Self> {
        let wait_resource = HostWaitResource::with_vthread_owner(Self::wait_site(detail), owner);
        let poller = Self::with_wait_resource(wait_resource)?;
        let observer: Arc<dyn VThreadShutdownObserver> = poller.inner.clone();
        owner.register_shutdown_observer(Arc::downgrade(&observer));
        Ok(poller)
    }

    pub fn backend_kind(&self) -> HostEventBackendKind {
        self.inner.backend
    }

    pub fn wake_token(&self) -> HostEventToken {
        self.inner.platform.wake_token()
    }

    pub fn wake(&self) -> io::Result<()> {
        self.inner.platform.wake()?;
        self.inner
            .telemetry
            .lock()
            .expect("host event telemetry mutex poisoned")
            .record_wake_request();
        Ok(())
    }

    pub fn snapshot(&self) -> HostWaitSnapshot {
        self.inner.wait_resource.snapshot()
    }

    pub fn telemetry(&self) -> HostEventTelemetry {
        self.inner
            .telemetry
            .lock()
            .expect("host event telemetry mutex poisoned")
            .clone()
    }

    pub fn poll(&self, timeout: Option<Duration>) -> io::Result<Vec<HostEvent>> {
        let poll_started_at = Instant::now();
        let _wait_guard = self.inner.wait_resource.begin_wait();
        let result = self.inner.platform.poll(timeout);
        let poll_latency = poll_started_at.elapsed();
        let mut telemetry = self
            .inner
            .telemetry
            .lock()
            .expect("host event telemetry mutex poisoned");
        match &result {
            Ok(events) => telemetry.record_poll_result(poll_latency, events),
            Err(_) => telemetry.record_poll_error(poll_latency),
        }
        drop(telemetry);
        result
    }

    #[cfg(unix)]
    pub fn register_fd(
        &self,
        token: HostEventToken,
        fd: RawFd,
        interest: HostEventInterest,
    ) -> io::Result<()> {
        self.inner.platform.register_fd(token, fd, interest)?;
        self.sync_registration_depth();
        Ok(())
    }

    #[cfg(unix)]
    pub fn reregister_fd(
        &self,
        token: HostEventToken,
        fd: RawFd,
        interest: HostEventInterest,
    ) -> io::Result<()> {
        self.inner.platform.reregister_fd(token, fd, interest)?;
        self.sync_registration_depth();
        Ok(())
    }

    #[cfg(unix)]
    pub fn deregister_fd(&self, token: HostEventToken) -> io::Result<()> {
        self.inner.platform.deregister_fd(token)?;
        self.sync_registration_depth();
        Ok(())
    }

    #[cfg(windows)]
    pub fn register_handle(
        &self,
        token: HostEventToken,
        handle: RawHandle,
        interest: HostEventInterest,
    ) -> io::Result<()> {
        self.inner
            .platform
            .register_handle(token, handle, interest)?;
        self.sync_registration_depth();
        Ok(())
    }

    #[cfg(windows)]
    pub fn reregister_handle(
        &self,
        token: HostEventToken,
        handle: RawHandle,
        interest: HostEventInterest,
    ) -> io::Result<()> {
        self.inner
            .platform
            .reregister_handle(token, handle, interest)?;
        self.sync_registration_depth();
        Ok(())
    }

    #[cfg(windows)]
    pub fn deregister_handle(&self, token: HostEventToken) -> io::Result<()> {
        self.inner.platform.deregister_handle(token)?;
        self.sync_registration_depth();
        Ok(())
    }

    #[cfg(windows)]
    pub fn post_event(&self, event: HostEvent) -> io::Result<()> {
        self.inner.platform.post_event(event)
    }

    fn with_wait_resource(wait_resource: Arc<HostWaitResource>) -> io::Result<Self> {
        let backend = HostEventBackendKind::platform_default();
        Ok(Self {
            inner: Arc::new(HostEventPollerInner {
                backend,
                wait_resource,
                telemetry: Mutex::new(HostEventTelemetry::default()),
                platform: PlatformHostEventPoller::new(backend)?,
            }),
        })
    }

    fn wait_site(detail: &'static str) -> HostWaitSite {
        HostWaitSite::new(HostWaitKind::HostIo, detail)
            .with_native_safe(true)
            .with_interruptible(true)
    }

    #[cfg(unix)]
    fn sync_registration_depth(&self) {
        let registration_depth = self.inner.platform.registration_depth();
        self.inner
            .telemetry
            .lock()
            .expect("host event telemetry mutex poisoned")
            .record_registration_depth(registration_depth);
    }

    #[cfg(windows)]
    fn sync_registration_depth(&self) {
        let registration_depth = self.inner.platform.registration_depth();
        self.inner
            .telemetry
            .lock()
            .expect("host event telemetry mutex poisoned")
            .record_registration_depth(registration_depth);
    }
}

impl VThreadShutdownObserver for HostEventPollerInner {
    fn owner_shutting_down(&self, _reason: Option<String>) {
        if self.platform.wake().is_ok() {
            self.telemetry
                .lock()
                .expect("host event telemetry mutex poisoned")
                .record_wake_request();
        }
        self.wait_resource.notify_all();
    }
}

#[cfg(any(
    target_os = "macos",
    target_os = "ios",
    target_os = "freebsd",
    target_os = "openbsd",
    target_os = "netbsd",
    target_os = "dragonfly"
))]
struct PlatformHostEventPoller {
    queue_fd: RawFd,
    registrations: Mutex<BTreeMap<HostEventToken, RegisteredFd>>,
}

#[cfg(any(
    target_os = "macos",
    target_os = "ios",
    target_os = "freebsd",
    target_os = "openbsd",
    target_os = "netbsd",
    target_os = "dragonfly"
))]
impl PlatformHostEventPoller {
    fn new(backend: HostEventBackendKind) -> io::Result<Self> {
        if backend != HostEventBackendKind::Kqueue {
            return Err(io::Error::new(
                io::ErrorKind::Unsupported,
                format!("{backend} host-event backend is not available on this platform"),
            ));
        }
        let queue_fd = unsafe { libc::kqueue() };
        if queue_fd < 0 {
            return Err(io::Error::last_os_error());
        }
        let poller = Self {
            queue_fd,
            registrations: Mutex::new(BTreeMap::new()),
        };
        if let Err(error) = poller.install_wakeup_event() {
            unsafe {
                libc::close(queue_fd);
            }
            return Err(error);
        }
        Ok(poller)
    }

    fn wake_token(&self) -> HostEventToken {
        HostEventToken::wake()
    }

    fn wake(&self) -> io::Result<()> {
        let change = kevent_change(
            1,
            libc::EVFILT_USER,
            0,
            libc::NOTE_TRIGGER,
            0,
            self.wake_token(),
        )?;
        self.apply_changes(&[change])
    }

    fn register_fd(
        &self,
        token: HostEventToken,
        fd: RawFd,
        interest: HostEventInterest,
    ) -> io::Result<()> {
        validate_registration_request(token, fd, interest, self.wake_token())?;
        let mut registrations = self
            .registrations
            .lock()
            .expect("host event registrations mutex poisoned");
        if registrations.contains_key(&token) {
            return Err(io::Error::new(
                io::ErrorKind::AlreadyExists,
                format!("host event token {} is already registered", token.raw()),
            ));
        }
        self.apply_registration(fd, token, interest, libc::EV_ADD | libc::EV_ENABLE)?;
        registrations.insert(token, RegisteredFd { fd, interest });
        Ok(())
    }

    fn reregister_fd(
        &self,
        token: HostEventToken,
        fd: RawFd,
        interest: HostEventInterest,
    ) -> io::Result<()> {
        validate_registration_request(token, fd, interest, self.wake_token())?;
        let mut registrations = self
            .registrations
            .lock()
            .expect("host event registrations mutex poisoned");
        let previous = registrations.get(&token).copied();
        if let Some(previous) = previous {
            self.apply_registration_delete_allow_missing(previous.fd, token, previous.interest)?;
        }
        if let Err(error) =
            self.apply_registration(fd, token, interest, libc::EV_ADD | libc::EV_ENABLE)
        {
            if let Some(previous) = previous {
                let _ = self.apply_registration(
                    previous.fd,
                    token,
                    previous.interest,
                    libc::EV_ADD | libc::EV_ENABLE,
                );
            }
            return Err(error);
        }
        registrations.insert(token, RegisteredFd { fd, interest });
        Ok(())
    }

    fn deregister_fd(&self, token: HostEventToken) -> io::Result<()> {
        let mut registrations = self
            .registrations
            .lock()
            .expect("host event registrations mutex poisoned");
        let Some(previous) = registrations.get(&token).copied() else {
            return Err(io::Error::new(
                io::ErrorKind::NotFound,
                format!("host event token {} is not registered", token.raw()),
            ));
        };
        self.apply_registration_delete_allow_missing(previous.fd, token, previous.interest)?;
        registrations.remove(&token);
        Ok(())
    }

    fn registration_depth(&self) -> usize {
        self.registrations
            .lock()
            .expect("host event registrations mutex poisoned")
            .len()
    }

    fn poll(&self, timeout: Option<Duration>) -> io::Result<Vec<HostEvent>> {
        const MAX_EVENTS: usize = 32;
        let mut events = vec![unsafe { std::mem::zeroed::<libc::kevent>() }; MAX_EVENTS];
        let mut timeout_storage = timeout.map(duration_to_timespec);
        let timeout_ptr = timeout_storage
            .as_mut()
            .map_or(std::ptr::null_mut(), |timeout| {
                timeout as *mut libc::timespec
            });
        let ready = unsafe {
            libc::kevent(
                self.queue_fd,
                std::ptr::null(),
                0,
                events.as_mut_ptr(),
                events.len() as libc::c_int,
                timeout_ptr.cast_const(),
            )
        };
        if ready < 0 {
            return Err(io::Error::last_os_error());
        }
        let ready = usize::try_from(ready).expect("kevent ready count should be non-negative");
        let mut merged = BTreeMap::<HostEventToken, HostEvent>::new();
        for event in events.into_iter().take(ready) {
            let token = token_from_udata(event.udata);
            let entry = merged.entry(token).or_insert(HostEvent {
                token,
                ..HostEvent::default()
            });
            if event.filter == libc::EVFILT_USER {
                entry.wake = true;
            } else if event.filter == libc::EVFILT_READ {
                entry.readable = true;
            } else if event.filter == libc::EVFILT_WRITE {
                entry.writable = true;
            }
            entry.eof |= (event.flags & libc::EV_EOF) != 0;
            if (event.flags & libc::EV_ERROR) != 0 && event.data != 0 {
                entry.error_code = Some(event.data as i32);
            }
        }
        Ok(merged.into_values().collect())
    }

    fn install_wakeup_event(&self) -> io::Result<()> {
        let change = kevent_change(
            1,
            libc::EVFILT_USER,
            libc::EV_ADD | libc::EV_CLEAR,
            0,
            0,
            self.wake_token(),
        )?;
        self.apply_changes(&[change])
    }

    fn apply_registration(
        &self,
        fd: RawFd,
        token: HostEventToken,
        interest: HostEventInterest,
        base_flags: libc::c_ushort,
    ) -> io::Result<()> {
        let mut changes = Vec::with_capacity(2);
        append_registration_changes(&mut changes, fd, token, interest, base_flags)?;
        self.apply_changes(&changes)
    }

    fn apply_changes(&self, changes: &[libc::kevent]) -> io::Result<()> {
        let changed = unsafe {
            libc::kevent(
                self.queue_fd,
                changes.as_ptr(),
                changes.len() as libc::c_int,
                std::ptr::null_mut(),
                0,
                std::ptr::null(),
            )
        };
        if changed < 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }

    fn apply_registration_delete_allow_missing(
        &self,
        fd: RawFd,
        token: HostEventToken,
        interest: HostEventInterest,
    ) -> io::Result<()> {
        match self.apply_registration(fd, token, interest, libc::EV_DELETE) {
            Ok(()) => Ok(()),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
            Err(error) => Err(error),
        }
    }
}

#[cfg(any(
    target_os = "macos",
    target_os = "ios",
    target_os = "freebsd",
    target_os = "openbsd",
    target_os = "netbsd",
    target_os = "dragonfly"
))]
impl Drop for PlatformHostEventPoller {
    fn drop(&mut self) {
        unsafe {
            libc::close(self.queue_fd);
        }
    }
}

#[cfg(any(
    target_os = "macos",
    target_os = "ios",
    target_os = "freebsd",
    target_os = "openbsd",
    target_os = "netbsd",
    target_os = "dragonfly"
))]
fn kevent_change(
    ident: libc::uintptr_t,
    filter: libc::c_short,
    flags: libc::c_ushort,
    fflags: libc::c_uint,
    data: libc::intptr_t,
    token: HostEventToken,
) -> io::Result<libc::kevent> {
    let token_data = usize::try_from(token.raw()).map_err(|_| {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            format!(
                "host event token {} does not fit into pointer-sized storage",
                token.raw()
            ),
        )
    })?;
    Ok(libc::kevent {
        ident,
        filter,
        flags,
        fflags,
        data,
        udata: token_data as *mut libc::c_void,
    })
}

#[cfg(any(
    target_os = "macos",
    target_os = "ios",
    target_os = "freebsd",
    target_os = "openbsd",
    target_os = "netbsd",
    target_os = "dragonfly"
))]
fn append_registration_changes(
    changes: &mut Vec<libc::kevent>,
    fd: RawFd,
    token: HostEventToken,
    interest: HostEventInterest,
    base_flags: libc::c_ushort,
) -> io::Result<()> {
    let flags = base_flags
        | if interest.one_shot && base_flags != libc::EV_DELETE {
            libc::EV_ONESHOT
        } else {
            0
        };
    if interest.readable {
        changes.push(kevent_change(
            fd as libc::uintptr_t,
            libc::EVFILT_READ,
            flags,
            0,
            0,
            token,
        )?);
    }
    if interest.writable {
        changes.push(kevent_change(
            fd as libc::uintptr_t,
            libc::EVFILT_WRITE,
            flags,
            0,
            0,
            token,
        )?);
    }
    Ok(())
}

#[cfg(any(
    target_os = "macos",
    target_os = "ios",
    target_os = "freebsd",
    target_os = "openbsd",
    target_os = "netbsd",
    target_os = "dragonfly"
))]
fn duration_to_timespec(duration: Duration) -> libc::timespec {
    libc::timespec {
        tv_sec: duration.as_secs().try_into().unwrap_or(libc::time_t::MAX),
        tv_nsec: duration.subsec_nanos().into(),
    }
}

#[cfg(any(
    target_os = "macos",
    target_os = "ios",
    target_os = "freebsd",
    target_os = "openbsd",
    target_os = "netbsd",
    target_os = "dragonfly"
))]
fn token_from_udata(udata: *mut libc::c_void) -> HostEventToken {
    HostEventToken::new(udata as usize as u64)
}

#[cfg(any(target_os = "linux", target_os = "android"))]
struct PlatformHostEventPoller {
    epoll_fd: RawFd,
    wake_fd: RawFd,
    registrations: Mutex<BTreeMap<HostEventToken, RegisteredFd>>,
}

#[cfg(any(target_os = "linux", target_os = "android"))]
impl PlatformHostEventPoller {
    fn new(backend: HostEventBackendKind) -> io::Result<Self> {
        if backend != HostEventBackendKind::Epoll {
            return Err(io::Error::new(
                io::ErrorKind::Unsupported,
                format!("{backend} host-event backend is not available on this platform"),
            ));
        }

        let epoll_fd = unsafe { libc::epoll_create1(libc::EPOLL_CLOEXEC) };
        if epoll_fd < 0 {
            return Err(io::Error::last_os_error());
        }

        let wake_fd = unsafe { libc::eventfd(0, libc::EFD_CLOEXEC | libc::EFD_NONBLOCK) };
        if wake_fd < 0 {
            let error = io::Error::last_os_error();
            unsafe {
                libc::close(epoll_fd);
            }
            return Err(error);
        }

        let poller = Self {
            epoll_fd,
            wake_fd,
            registrations: Mutex::new(BTreeMap::new()),
        };
        if let Err(error) = poller.install_wakeup_event() {
            unsafe {
                libc::close(wake_fd);
                libc::close(epoll_fd);
            }
            return Err(error);
        }
        Ok(poller)
    }

    fn wake_token(&self) -> HostEventToken {
        HostEventToken::wake()
    }

    fn wake(&self) -> io::Result<()> {
        let value = 1u64.to_ne_bytes();
        loop {
            let written = unsafe {
                libc::write(
                    self.wake_fd,
                    value.as_ptr().cast::<libc::c_void>(),
                    value.len(),
                )
            };
            if written == value.len() as isize {
                return Ok(());
            }
            if written < 0 {
                let error = io::Error::last_os_error();
                match error.kind() {
                    io::ErrorKind::Interrupted => continue,
                    io::ErrorKind::WouldBlock => return Ok(()),
                    _ => return Err(error),
                }
            }
            return Err(io::Error::new(
                io::ErrorKind::WriteZero,
                "host event wake write did not publish a full eventfd counter",
            ));
        }
    }

    fn register_fd(
        &self,
        token: HostEventToken,
        fd: RawFd,
        interest: HostEventInterest,
    ) -> io::Result<()> {
        validate_registration_request(token, fd, interest, self.wake_token())?;
        let mut registrations = self
            .registrations
            .lock()
            .expect("host event registrations mutex poisoned");
        if registrations.contains_key(&token) {
            return Err(io::Error::new(
                io::ErrorKind::AlreadyExists,
                format!("host event token {} is already registered", token.raw()),
            ));
        }
        self.apply_registration(libc::EPOLL_CTL_ADD, fd, token, interest)?;
        registrations.insert(token, RegisteredFd { fd, interest });
        Ok(())
    }

    fn reregister_fd(
        &self,
        token: HostEventToken,
        fd: RawFd,
        interest: HostEventInterest,
    ) -> io::Result<()> {
        validate_registration_request(token, fd, interest, self.wake_token())?;
        let mut registrations = self
            .registrations
            .lock()
            .expect("host event registrations mutex poisoned");
        let previous = registrations.get(&token).copied();

        let update_result = match previous {
            Some(previous) if previous.fd == fd => {
                self.apply_registration(libc::EPOLL_CTL_MOD, fd, token, interest)
            }
            Some(previous) => {
                self.apply_registration_delete_allow_missing(
                    previous.fd,
                    token,
                    previous.interest,
                )?;
                match self.apply_registration(libc::EPOLL_CTL_ADD, fd, token, interest) {
                    Ok(()) => Ok(()),
                    Err(error) => {
                        let _ = self.apply_registration(
                            libc::EPOLL_CTL_ADD,
                            previous.fd,
                            token,
                            previous.interest,
                        );
                        Err(error)
                    }
                }
            }
            None => self.apply_registration(libc::EPOLL_CTL_ADD, fd, token, interest),
        };

        update_result?;
        registrations.insert(token, RegisteredFd { fd, interest });
        Ok(())
    }

    fn deregister_fd(&self, token: HostEventToken) -> io::Result<()> {
        let mut registrations = self
            .registrations
            .lock()
            .expect("host event registrations mutex poisoned");
        let Some(previous) = registrations.get(&token).copied() else {
            return Err(io::Error::new(
                io::ErrorKind::NotFound,
                format!("host event token {} is not registered", token.raw()),
            ));
        };
        self.apply_registration_delete_allow_missing(previous.fd, token, previous.interest)?;
        registrations.remove(&token);
        Ok(())
    }

    fn registration_depth(&self) -> usize {
        self.registrations
            .lock()
            .expect("host event registrations mutex poisoned")
            .len()
    }

    fn poll(&self, timeout: Option<Duration>) -> io::Result<Vec<HostEvent>> {
        const MAX_EVENTS: usize = 32;
        let mut events = vec![libc::epoll_event { events: 0, u64: 0 }; MAX_EVENTS];
        let timeout_ms = timeout_to_epoll_millis(timeout);
        let ready = unsafe {
            libc::epoll_wait(
                self.epoll_fd,
                events.as_mut_ptr(),
                events.len() as libc::c_int,
                timeout_ms,
            )
        };
        if ready < 0 {
            return Err(io::Error::last_os_error());
        }
        let ready = usize::try_from(ready).expect("epoll ready count should be non-negative");
        let registrations = self
            .registrations
            .lock()
            .expect("host event registrations mutex poisoned");
        let mut merged = BTreeMap::<HostEventToken, HostEvent>::new();
        let mut saw_wake = false;
        for event in events.into_iter().take(ready) {
            let token = HostEventToken::new(event.u64);
            let entry = merged.entry(token).or_insert(HostEvent {
                token,
                ..HostEvent::default()
            });
            let flags = event.events;
            if token == self.wake_token() {
                saw_wake = true;
                entry.wake = true;
                continue;
            }
            if (flags & libc::EPOLLIN as u32) != 0 {
                entry.readable = true;
            }
            if (flags & libc::EPOLLOUT as u32) != 0 {
                entry.writable = true;
            }
            if (flags & epoll_observed_eof_flags()) != 0 {
                entry.eof = true;
            }
            if (flags & libc::EPOLLERR as u32) != 0 {
                entry.error_code = entry.error_code.or_else(|| {
                    registrations
                        .get(&token)
                        .and_then(|registered| fd_error_code(registered.fd))
                });
            }
        }
        drop(registrations);
        if saw_wake {
            self.drain_wake_fd()?;
        }
        Ok(merged.into_values().collect())
    }

    fn install_wakeup_event(&self) -> io::Result<()> {
        self.apply_registration(
            libc::EPOLL_CTL_ADD,
            self.wake_fd,
            self.wake_token(),
            HostEventInterest::readable(),
        )
    }

    fn apply_registration(
        &self,
        operation: libc::c_int,
        fd: RawFd,
        token: HostEventToken,
        interest: HostEventInterest,
    ) -> io::Result<()> {
        let mut event = epoll_event(token, interest);
        let result = unsafe { libc::epoll_ctl(self.epoll_fd, operation, fd, &mut event) };
        if result < 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }

    fn apply_registration_delete_allow_missing(
        &self,
        fd: RawFd,
        token: HostEventToken,
        interest: HostEventInterest,
    ) -> io::Result<()> {
        match self.apply_registration(libc::EPOLL_CTL_DEL, fd, token, interest) {
            Ok(()) => Ok(()),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
            Err(error) => Err(error),
        }
    }

    fn drain_wake_fd(&self) -> io::Result<()> {
        let mut buffer = [0u8; std::mem::size_of::<u64>()];
        loop {
            let read = unsafe {
                libc::read(
                    self.wake_fd,
                    buffer.as_mut_ptr().cast::<libc::c_void>(),
                    buffer.len(),
                )
            };
            if read == buffer.len() as isize {
                return Ok(());
            }
            if read < 0 {
                let error = io::Error::last_os_error();
                match error.kind() {
                    io::ErrorKind::Interrupted => continue,
                    io::ErrorKind::WouldBlock => return Ok(()),
                    _ => return Err(error),
                }
            }
            return Err(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                "host event wake read did not consume a full eventfd counter",
            ));
        }
    }
}

#[cfg(any(target_os = "linux", target_os = "android"))]
impl Drop for PlatformHostEventPoller {
    fn drop(&mut self) {
        unsafe {
            libc::close(self.wake_fd);
            libc::close(self.epoll_fd);
        }
    }
}

#[cfg(any(target_os = "linux", target_os = "android"))]
fn epoll_event(token: HostEventToken, interest: HostEventInterest) -> libc::epoll_event {
    libc::epoll_event {
        events: epoll_interest_flags(interest),
        u64: token.raw(),
    }
}

#[cfg(any(target_os = "linux", target_os = "android"))]
fn epoll_interest_flags(interest: HostEventInterest) -> u32 {
    let mut flags = 0u32;
    if interest.readable {
        flags |= libc::EPOLLIN as u32;
    }
    if interest.writable {
        flags |= libc::EPOLLOUT as u32;
    }
    if interest.one_shot {
        flags |= libc::EPOLLONESHOT as u32;
    }
    flags
}

#[cfg(any(target_os = "linux", target_os = "android"))]
fn epoll_observed_eof_flags() -> u32 {
    let mut flags = libc::EPOLLHUP as u32;
    #[cfg(any(target_os = "linux", target_os = "android"))]
    {
        flags |= libc::EPOLLRDHUP as u32;
    }
    flags
}

#[cfg(any(target_os = "linux", target_os = "android"))]
fn fd_error_code(fd: RawFd) -> Option<i32> {
    let mut error = 0i32;
    let mut length = std::mem::size_of::<i32>() as libc::socklen_t;
    let result = unsafe {
        libc::getsockopt(
            fd,
            libc::SOL_SOCKET,
            libc::SO_ERROR,
            (&mut error as *mut i32).cast::<libc::c_void>(),
            &mut length,
        )
    };
    if result == 0 && error != 0 {
        Some(error)
    } else {
        None
    }
}

#[cfg(any(target_os = "linux", target_os = "android"))]
fn timeout_to_epoll_millis(timeout: Option<Duration>) -> libc::c_int {
    let Some(timeout) = timeout else {
        return -1;
    };
    let millis = timeout.as_millis();
    if millis == 0 && timeout > Duration::ZERO {
        1
    } else {
        millis.min(libc::c_int::MAX as u128) as libc::c_int
    }
}

#[cfg(windows)]
struct PlatformHostEventPoller {
    completion_port: usize,
    registrations: Mutex<BTreeMap<HostEventToken, RegisteredHandle>>,
    posted_events: Mutex<BTreeMap<u32, HostEvent>>,
    next_posted_event_id: AtomicU32,
}

#[cfg(windows)]
impl PlatformHostEventPoller {
    fn new(backend: HostEventBackendKind) -> io::Result<Self> {
        if backend != HostEventBackendKind::Iocp {
            return Err(io::Error::new(
                io::ErrorKind::Unsupported,
                format!("{backend} host-event backend is not available on this platform"),
            ));
        }

        let completion_port =
            unsafe { CreateIoCompletionPort(invalid_handle_value(), std::ptr::null_mut(), 0, 0) };
        if completion_port.is_null() {
            return Err(io::Error::last_os_error());
        }

        Ok(Self {
            completion_port: completion_port as usize,
            registrations: Mutex::new(BTreeMap::new()),
            posted_events: Mutex::new(BTreeMap::new()),
            next_posted_event_id: AtomicU32::new(1),
        })
    }

    fn wake_token(&self) -> HostEventToken {
        HostEventToken::wake()
    }

    fn wake(&self) -> io::Result<()> {
        self.post_completion_status(0, self.wake_token(), std::ptr::null_mut())
    }

    fn post_event(&self, event: HostEvent) -> io::Result<()> {
        if event.wake {
            if event.token != self.wake_token() {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "wake events must use the reserved wake token",
                ));
            }
            return self.wake();
        }
        if event.token == self.wake_token() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "non-wake events cannot use the reserved wake token",
            ));
        }

        let event_id = self.next_posted_event_id.fetch_add(1, Ordering::Relaxed);
        if event_id == 0 {
            return Err(io::Error::other(
                "host event IOCP posted-event id overflowed",
            ));
        }

        let mut posted_events = self
            .posted_events
            .lock()
            .expect("host event posted-events mutex poisoned");
        posted_events.insert(event_id, event);
        drop(posted_events);

        if let Err(error) =
            self.post_completion_status(event_id, event.token, iocp_posted_event_sentinel())
        {
            self.posted_events
                .lock()
                .expect("host event posted-events mutex poisoned")
                .remove(&event_id);
            return Err(error);
        }
        Ok(())
    }

    fn register_handle(
        &self,
        token: HostEventToken,
        handle: RawHandle,
        interest: HostEventInterest,
    ) -> io::Result<()> {
        validate_handle_registration_request(token, handle, interest, self.wake_token())?;
        let mut registrations = self
            .registrations
            .lock()
            .expect("host event registrations mutex poisoned");
        if registrations.contains_key(&token) {
            return Err(io::Error::new(
                io::ErrorKind::AlreadyExists,
                format!("host event token {} is already registered", token.raw()),
            ));
        }
        self.associate_handle(handle, token)?;
        registrations.insert(
            token,
            RegisteredHandle {
                handle: handle as usize,
                interest,
            },
        );
        Ok(())
    }

    fn reregister_handle(
        &self,
        token: HostEventToken,
        handle: RawHandle,
        interest: HostEventInterest,
    ) -> io::Result<()> {
        validate_handle_registration_request(token, handle, interest, self.wake_token())?;
        let mut registrations = self
            .registrations
            .lock()
            .expect("host event registrations mutex poisoned");
        if let Some(previous) = registrations.get_mut(&token) {
            if previous.handle != handle as usize {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "IOCP registrations cannot change the associated handle for an existing token",
                ));
            }
            previous.interest = interest;
            return Ok(());
        }

        self.associate_handle(handle, token)?;
        registrations.insert(
            token,
            RegisteredHandle {
                handle: handle as usize,
                interest,
            },
        );
        Ok(())
    }

    fn deregister_handle(&self, token: HostEventToken) -> io::Result<()> {
        let mut registrations = self
            .registrations
            .lock()
            .expect("host event registrations mutex poisoned");
        if registrations.remove(&token).is_none() {
            return Err(io::Error::new(
                io::ErrorKind::NotFound,
                format!("host event token {} is not registered", token.raw()),
            ));
        }
        Ok(())
    }

    fn registration_depth(&self) -> usize {
        self.registrations
            .lock()
            .expect("host event registrations mutex poisoned")
            .len()
    }

    fn poll(&self, timeout: Option<Duration>) -> io::Result<Vec<HostEvent>> {
        const MAX_EVENTS: usize = 32;
        let mut entries = [OverlappedEntry::default(); MAX_EVENTS];
        let mut removed = 0u32;
        let ready = unsafe {
            GetQueuedCompletionStatusEx(
                self.completion_port as RawHandle,
                entries.as_mut_ptr(),
                entries.len() as u32,
                &mut removed,
                timeout_to_windows_millis(timeout),
                0,
            )
        };
        if ready == 0 {
            let error = io::Error::last_os_error();
            if error.raw_os_error() == Some(WAIT_TIMEOUT_ERROR) {
                return Ok(Vec::new());
            }
            return Err(error);
        }

        let registrations = self
            .registrations
            .lock()
            .expect("host event registrations mutex poisoned");
        let mut posted_events = self
            .posted_events
            .lock()
            .expect("host event posted-events mutex poisoned");
        let mut merged = BTreeMap::<HostEventToken, HostEvent>::new();

        for entry in entries.into_iter().take(removed as usize) {
            let token = token_from_completion_key(entry.lp_completion_key);
            if token == self.wake_token() {
                merge_host_event(
                    &mut merged,
                    HostEvent {
                        token,
                        wake: true,
                        ..HostEvent::default()
                    },
                );
                continue;
            }

            let event =
                if entry.lp_overlapped == iocp_posted_event_sentinel() {
                    posted_events.remove(&entry.dw_number_of_bytes_transferred).ok_or_else(|| {
                    io::Error::new(
                        io::ErrorKind::InvalidData,
                        format!(
                            "host event IOCP posted-event id {} was not present during poll",
                            entry.dw_number_of_bytes_transferred
                        ),
                    )
                })?
                } else {
                    let mut event = HostEvent {
                        token,
                        ..HostEvent::default()
                    };
                    if let Some(registration) = registrations.get(&token) {
                        event.readable = registration.interest.readable;
                        event.writable = registration.interest.writable;
                    } else {
                        continue;
                    }
                    event
                };
            merge_host_event(&mut merged, HostEvent { token, ..event });
        }

        Ok(merged.into_values().collect())
    }

    fn associate_handle(&self, handle: RawHandle, token: HostEventToken) -> io::Result<()> {
        let associated = unsafe {
            CreateIoCompletionPort(
                handle,
                self.completion_port as RawHandle,
                completion_key(token)?,
                0,
            )
        };
        if associated.is_null() {
            return Err(io::Error::last_os_error());
        }
        if associated as usize != self.completion_port {
            unsafe {
                CloseHandle(associated);
            }
            return Err(io::Error::other(
                "IOCP association returned an unexpected completion port handle",
            ));
        }
        Ok(())
    }

    fn post_completion_status(
        &self,
        bytes_transferred: u32,
        token: HostEventToken,
        overlapped: *mut c_void,
    ) -> io::Result<()> {
        let posted = unsafe {
            PostQueuedCompletionStatus(
                self.completion_port as RawHandle,
                bytes_transferred,
                completion_key(token)?,
                overlapped,
            )
        };
        if posted == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }
}

#[cfg(windows)]
impl Drop for PlatformHostEventPoller {
    fn drop(&mut self) {
        unsafe {
            CloseHandle(self.completion_port as RawHandle);
        }
    }
}

#[cfg(windows)]
fn merge_host_event(merged: &mut BTreeMap<HostEventToken, HostEvent>, event: HostEvent) {
    let entry = merged.entry(event.token).or_insert(HostEvent {
        token: event.token,
        ..HostEvent::default()
    });
    entry.readable |= event.readable;
    entry.writable |= event.writable;
    entry.wake |= event.wake;
    entry.eof |= event.eof;
    if entry.error_code.is_none() {
        entry.error_code = event.error_code;
    }
}

#[cfg(windows)]
fn invalid_handle_value() -> RawHandle {
    usize::MAX as RawHandle
}

#[cfg(windows)]
fn iocp_posted_event_sentinel() -> *mut c_void {
    IOCP_POSTED_EVENT_SENTINEL_RAW as *mut c_void
}

#[cfg(windows)]
fn completion_key(token: HostEventToken) -> io::Result<usize> {
    usize::try_from(token.raw()).map_err(|_| {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            format!(
                "host event token {} does not fit into pointer-sized IOCP completion keys",
                token.raw()
            ),
        )
    })
}

#[cfg(windows)]
fn token_from_completion_key(key: usize) -> HostEventToken {
    HostEventToken::new(key as u64)
}

#[cfg(windows)]
fn timeout_to_windows_millis(timeout: Option<Duration>) -> u32 {
    const INFINITE_TIMEOUT: u32 = u32::MAX;

    let Some(timeout) = timeout else {
        return INFINITE_TIMEOUT;
    };
    let millis = timeout.as_millis();
    if millis == 0 && timeout > Duration::ZERO {
        1
    } else {
        millis.min((u32::MAX - 1) as u128) as u32
    }
}

#[cfg(windows)]
#[repr(C)]
#[derive(Clone, Copy, Default)]
struct OverlappedEntry {
    lp_completion_key: usize,
    lp_overlapped: *mut c_void,
    internal: usize,
    dw_number_of_bytes_transferred: u32,
}

#[cfg(windows)]
#[link(name = "kernel32")]
unsafe extern "system" {
    fn CloseHandle(object: RawHandle) -> i32;
    fn CreateIoCompletionPort(
        file_handle: RawHandle,
        existing_completion_port: RawHandle,
        completion_key: usize,
        number_of_concurrent_threads: u32,
    ) -> RawHandle;
    fn GetQueuedCompletionStatusEx(
        completion_port: RawHandle,
        completion_port_entries: *mut OverlappedEntry,
        ul_count: u32,
        ul_num_entries_removed: *mut u32,
        dw_milliseconds: u32,
        f_alertable: i32,
    ) -> i32;
    fn PostQueuedCompletionStatus(
        completion_port: RawHandle,
        dw_number_of_bytes_transferred: u32,
        dw_completion_key: usize,
        lp_overlapped: *mut c_void,
    ) -> i32;
}

#[cfg(not(any(
    target_os = "macos",
    target_os = "ios",
    target_os = "freebsd",
    target_os = "openbsd",
    target_os = "netbsd",
    target_os = "dragonfly",
    target_os = "linux",
    target_os = "android",
    windows
)))]
struct PlatformHostEventPoller {
    backend: HostEventBackendKind,
}

#[cfg(not(any(
    target_os = "macos",
    target_os = "ios",
    target_os = "freebsd",
    target_os = "openbsd",
    target_os = "netbsd",
    target_os = "dragonfly",
    target_os = "linux",
    target_os = "android",
    windows
)))]
impl PlatformHostEventPoller {
    fn new(backend: HostEventBackendKind) -> io::Result<Self> {
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            format!("{backend} host-event backend is not implemented on this platform"),
        ))
    }

    fn wake_token(&self) -> HostEventToken {
        HostEventToken::wake()
    }

    fn wake(&self) -> io::Result<()> {
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            format!(
                "{} host-event backend is not implemented on this platform",
                self.backend
            ),
        ))
    }

    fn poll(&self, _timeout: Option<Duration>) -> io::Result<Vec<HostEvent>> {
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            format!(
                "{} host-event backend is not implemented on this platform",
                self.backend
            ),
        ))
    }

    fn registration_depth(&self) -> usize {
        0
    }

    #[cfg(unix)]
    fn register_fd(
        &self,
        _token: HostEventToken,
        _fd: RawFd,
        _interest: HostEventInterest,
    ) -> io::Result<()> {
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            format!(
                "{} host-event backend is not implemented on this platform",
                self.backend
            ),
        ))
    }

    #[cfg(unix)]
    fn reregister_fd(
        &self,
        _token: HostEventToken,
        _fd: RawFd,
        _interest: HostEventInterest,
    ) -> io::Result<()> {
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            format!(
                "{} host-event backend is not implemented on this platform",
                self.backend
            ),
        ))
    }

    #[cfg(unix)]
    fn deregister_fd(&self, _token: HostEventToken) -> io::Result<()> {
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            format!(
                "{} host-event backend is not implemented on this platform",
                self.backend
            ),
        ))
    }
}
