use super::async_context::{AsyncContextDomain, AsyncContextRuntime};
use super::host_async::{
    HostAsyncCompletion, HostAsyncCompletionError, HostAsyncCompletionTelemetrySnapshot,
};
#[cfg(any(unix, windows))]
use super::host_event::{HostEventInterest, HostEventPoller, HostEventToken};
#[cfg(windows)]
use super::vthread::VThreadShutdownObserver;
use super::vthread::{VThread, VThreadError};
#[cfg(windows)]
use std::collections::BTreeMap;
use std::collections::{BTreeSet, VecDeque};
#[cfg(windows)]
use std::ffi::c_void;
use std::fmt;
use std::io::{self, Read};
#[cfg(any(not(windows), test))]
use std::io::Write;
use std::net::{Shutdown as StdShutdown, SocketAddr, TcpListener, TcpStream, ToSocketAddrs};
#[cfg(unix)]
use std::os::fd::AsRawFd;
#[cfg(windows)]
use std::os::windows::io::{AsRawSocket, RawHandle, RawSocket};
#[cfg(windows)]
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, mpsc};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};
use url::Url;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HostNetOperationKind {
    DnsLookup,
    HttpRequest,
    BindTcpListener,
    AcceptTcp,
    ConnectTcp,
    ReadTcp,
    WriteTcp,
    ShutdownTcp,
    CloseTcpStream,
    CloseTcpListener,
}

impl HostNetOperationKind {
    const fn detail(self) -> &'static str {
        match self {
            Self::DnsLookup => "host_net.dns_lookup",
            Self::HttpRequest => "host_net.http_request",
            Self::BindTcpListener => "host_net.bind_tcp_listener",
            Self::AcceptTcp => "host_net.accept_tcp",
            Self::ConnectTcp => "host_net.connect_tcp",
            Self::ReadTcp => "host_net.read_tcp",
            Self::WriteTcp => "host_net.write_tcp",
            Self::ShutdownTcp => "host_net.shutdown_tcp",
            Self::CloseTcpStream => "host_net.close_tcp_stream",
            Self::CloseTcpListener => "host_net.close_tcp_listener",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HostTcpShutdown {
    Read,
    Write,
    Both,
}

impl HostTcpShutdown {
    fn into_std(self) -> StdShutdown {
        match self {
            Self::Read => StdShutdown::Read,
            Self::Write => StdShutdown::Write,
            Self::Both => StdShutdown::Both,
        }
    }
}

const DEFAULT_HTTP_CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
const DEFAULT_HTTP_IO_TIMEOUT: Duration = Duration::from_secs(30);
const DEFAULT_HTTP_MAX_RESPONSE_HEADER_BYTES: usize = 32 * 1024;
const DEFAULT_HTTP_MAX_RESPONSE_BODY_BYTES: usize = 8 * 1024 * 1024;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HostHttpRequest {
    pub method: String,
    pub url: String,
    pub body: Vec<u8>,
    pub connect_timeout: Duration,
    pub io_timeout: Duration,
    pub max_response_header_bytes: usize,
    pub max_response_body_bytes: usize,
}

impl HostHttpRequest {
    pub fn new(method: impl Into<String>, url: impl Into<String>) -> io::Result<Self> {
        let method = method.into();
        validate_host_http_method(&method)?;
        let url = url.into();
        validate_host_http_url(&url)?;
        Ok(Self {
            method,
            url,
            body: Vec::new(),
            connect_timeout: DEFAULT_HTTP_CONNECT_TIMEOUT,
            io_timeout: DEFAULT_HTTP_IO_TIMEOUT,
            max_response_header_bytes: DEFAULT_HTTP_MAX_RESPONSE_HEADER_BYTES,
            max_response_body_bytes: DEFAULT_HTTP_MAX_RESPONSE_BODY_BYTES,
        })
    }

    pub fn get(url: impl Into<String>) -> io::Result<Self> {
        Self::new("GET", url)
    }

    pub fn with_body(mut self, body: impl Into<Vec<u8>>) -> Self {
        self.body = body.into();
        self
    }

    pub fn with_connect_timeout(mut self, timeout: Duration) -> Self {
        self.connect_timeout = timeout;
        self
    }

    pub fn with_io_timeout(mut self, timeout: Duration) -> Self {
        self.io_timeout = timeout;
        self
    }

    pub fn with_max_response_header_bytes(mut self, max_bytes: usize) -> Self {
        self.max_response_header_bytes = max_bytes.max(1);
        self
    }

    pub fn with_max_response_body_bytes(mut self, max_bytes: usize) -> Self {
        self.max_response_body_bytes = max_bytes.max(1);
        self
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HostHttpResponse {
    pub url: String,
    pub status_code: u16,
    pub status_text: String,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

#[derive(Debug)]
pub enum HostNetRuntimeInitError {
    ZeroWorkers,
    Spawn(io::Error),
}

impl fmt::Display for HostNetRuntimeInitError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::ZeroWorkers => {
                formatter.write_str("host network runtime requires at least one worker")
            }
            Self::Spawn(error) => write!(formatter, "failed to spawn host network worker: {error}"),
        }
    }
}

impl std::error::Error for HostNetRuntimeInitError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Spawn(error) => Some(error),
            Self::ZeroWorkers => None,
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum HostNetSubmitError {
    ShuttingDown,
}

impl fmt::Display for HostNetSubmitError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::ShuttingDown => formatter.write_str("host network runtime is shutting down"),
        }
    }
}

impl std::error::Error for HostNetSubmitError {}

#[derive(Debug)]
pub enum HostNetError {
    Io(io::Error),
    Cancelled { reason: Option<String> },
    Dispatch(HostAsyncCompletionError),
    ResultChannelClosed,
}

impl HostNetError {
    pub fn io_kind(&self) -> Option<io::ErrorKind> {
        match self {
            Self::Io(error) => Some(error.kind()),
            Self::Cancelled { .. } | Self::Dispatch(_) | Self::ResultChannelClosed => None,
        }
    }
}

impl fmt::Display for HostNetError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(error) => write!(formatter, "{error}"),
            Self::Cancelled { reason } => match reason {
                Some(reason) => write!(formatter, "host network task cancelled: {reason}"),
                None => formatter.write_str("host network task cancelled"),
            },
            Self::Dispatch(error) => write!(formatter, "{error}"),
            Self::ResultChannelClosed => {
                formatter.write_str("host network result channel closed before completion")
            }
        }
    }
}

impl std::error::Error for HostNetError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io(error) => Some(error),
            Self::Cancelled { .. } => None,
            Self::Dispatch(error) => Some(error),
            Self::ResultChannelClosed => None,
        }
    }
}

#[derive(Debug)]
pub enum HostNetJoinError {
    Timeout,
    Task(HostNetError),
}

impl fmt::Display for HostNetJoinError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Timeout => formatter.write_str("host network task timed out"),
            Self::Task(error) => write!(formatter, "{error}"),
        }
    }
}

impl std::error::Error for HostNetJoinError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Timeout => None,
            Self::Task(error) => Some(error),
        }
    }
}

const DEFAULT_STREAM_WRITE_HIGH_WATERMARK_BYTES: usize = 64 * 1024;
const DEFAULT_STREAM_WRITE_LOW_WATERMARK_BYTES: usize = 32 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HostTcpStreamBackpressureConfig {
    pub high_watermark_bytes: usize,
    pub low_watermark_bytes: usize,
}

impl Default for HostTcpStreamBackpressureConfig {
    fn default() -> Self {
        Self {
            high_watermark_bytes: DEFAULT_STREAM_WRITE_HIGH_WATERMARK_BYTES,
            low_watermark_bytes: DEFAULT_STREAM_WRITE_LOW_WATERMARK_BYTES,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HostTcpStreamBackpressureConfigError {
    ZeroHighWatermark,
    LowWatermarkExceedsHighWatermark {
        low_watermark_bytes: usize,
        high_watermark_bytes: usize,
    },
}

impl fmt::Display for HostTcpStreamBackpressureConfigError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::ZeroHighWatermark => {
                formatter.write_str("stream write backpressure requires a non-zero high watermark")
            }
            Self::LowWatermarkExceedsHighWatermark {
                low_watermark_bytes,
                high_watermark_bytes,
            } => write!(
                formatter,
                "stream write low watermark {low_watermark_bytes} cannot exceed high watermark {high_watermark_bytes}"
            ),
        }
    }
}

impl std::error::Error for HostTcpStreamBackpressureConfigError {}

impl HostTcpStreamBackpressureConfig {
    pub fn new(
        high_watermark_bytes: usize,
        low_watermark_bytes: usize,
    ) -> Result<Self, HostTcpStreamBackpressureConfigError> {
        if high_watermark_bytes == 0 {
            return Err(HostTcpStreamBackpressureConfigError::ZeroHighWatermark);
        }
        if low_watermark_bytes > high_watermark_bytes {
            return Err(
                HostTcpStreamBackpressureConfigError::LowWatermarkExceedsHighWatermark {
                    low_watermark_bytes,
                    high_watermark_bytes,
                },
            );
        }
        Ok(Self {
            high_watermark_bytes,
            low_watermark_bytes,
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HostTcpStreamBackpressureSnapshot {
    pub pending_write_bytes: usize,
    pub pending_write_operations: usize,
    pub high_watermark_bytes: usize,
    pub low_watermark_bytes: usize,
    pub is_backpressured: bool,
    pub drain_notifications: u64,
}

fn closed_listener_error(
    handle_id: u64,
    bind_target: &str,
    operation: HostNetOperationKind,
) -> io::Error {
    io::Error::new(
        io::ErrorKind::BrokenPipe,
        format!(
            "host TCP listener handle {handle_id} for {bind_target} is already closed during {}",
            operation.detail()
        ),
    )
}

#[cfg(unix)]
fn configure_connected_stream_for_steady_state(stream: &TcpStream) -> io::Result<()> {
    stream.set_nonblocking(true)
}

#[cfg(not(unix))]
fn configure_connected_stream_for_steady_state(_stream: &TcpStream) -> io::Result<()> {
    Ok(())
}

#[cfg(any(unix, windows))]
fn owner_is_shutting_down(owner: &VThread) -> bool {
    matches!(
        owner.state(),
        super::vthread::VThreadState::ShuttingDown | super::vthread::VThreadState::Terminated
    )
}

#[cfg(any(unix, windows))]
fn owner_shutdown_interrupt_error(operation: HostNetOperationKind) -> io::Error {
    io::Error::new(
        io::ErrorKind::Interrupted,
        format!(
            "{} interrupted while its owning vThread was shutting down",
            operation.detail()
        ),
    )
}

#[cfg(unix)]
fn wait_for_connected_stream_ready(
    owner: &VThread,
    stream: &TcpStream,
    operation: HostNetOperationKind,
    interest: HostEventInterest,
    readiness_waits: &mut u64,
) -> io::Result<()> {
    if owner_is_shutting_down(owner) {
        return Err(owner_shutdown_interrupt_error(operation));
    }
    *readiness_waits = readiness_waits
        .checked_add(1)
        .expect("host network readiness wait counter overflowed");
    let poller = HostEventPoller::with_vthread_owner(operation.detail(), owner)?;
    let token = HostEventToken::new(1);
    poller.register_fd(token, stream.as_raw_fd(), interest.with_one_shot(true))?;
    loop {
        let events = poller.poll(None)?;
        if owner_is_shutting_down(owner) {
            return Err(owner_shutdown_interrupt_error(operation));
        }
        for event in events {
            if event.is_wake() || event.token != token {
                continue;
            }
            if let Some(error_code) = event.error_code {
                return Err(io::Error::from_raw_os_error(error_code));
            }
            return Ok(());
        }
    }
}

#[cfg(windows)]
const SOCKET_ERROR: i32 = -1;
#[cfg(windows)]
const ERROR_IO_PENDING: i32 = 997;
#[cfg(windows)]
const ERROR_OPERATION_ABORTED: i32 = 995;
#[cfg(windows)]
const ERROR_NOT_FOUND: i32 = 1168;
#[cfg(all(windows, test))]
const WINDOWS_SOL_SOCKET: i32 = 0xffff;
#[cfg(all(windows, test))]
const WINDOWS_SO_SNDBUF: i32 = 0x1001;
#[cfg(all(windows, test))]
const WINDOWS_SO_RCVBUF: i32 = 0x1002;

#[cfg(windows)]
#[repr(C)]
#[derive(Default)]
struct WindowsOverlapped {
    internal: usize,
    internal_high: usize,
    offset: u32,
    offset_high: u32,
    h_event: *mut c_void,
}

#[cfg(windows)]
#[repr(C)]
struct WindowsWsabuf {
    len: u32,
    buf: *mut i8,
}

#[cfg(windows)]
impl WindowsWsabuf {
    fn from_mut_slice(bytes: &mut [u8]) -> io::Result<Self> {
        let len = u32::try_from(bytes.len()).map_err(|_| {
            io::Error::new(
                io::ErrorKind::InvalidInput,
                format!(
                    "host network read buffer of {} bytes exceeds the Windows WSABUF limit",
                    bytes.len()
                ),
            )
        })?;
        Ok(Self {
            len,
            buf: if bytes.is_empty() {
                std::ptr::null_mut()
            } else {
                bytes.as_mut_ptr().cast::<i8>()
            },
        })
    }

    fn from_slice(bytes: &[u8]) -> io::Result<Self> {
        let len = u32::try_from(bytes.len()).map_err(|_| {
            io::Error::new(
                io::ErrorKind::InvalidInput,
                format!(
                    "host network write buffer of {} bytes exceeds the Windows WSABUF limit",
                    bytes.len()
                ),
            )
        })?;
        Ok(Self {
            len,
            buf: if bytes.is_empty() {
                std::ptr::null_mut()
            } else {
                bytes.as_ptr() as *mut i8
            },
        })
    }
}

#[cfg(windows)]
type WindowsOverlappedCompletionRoutine =
    Option<unsafe extern "system" fn(u32, u32, *mut WindowsOverlapped, u32)>;

#[cfg(windows)]
#[derive(Clone)]
struct WindowsConnectedStreamPollerState {
    poller: HostEventPoller,
    token: HostEventToken,
}

#[cfg(windows)]
struct WindowsConnectedStreamShutdownObserver {
    poller: HostEventPoller,
}

#[cfg(windows)]
impl VThreadShutdownObserver for WindowsConnectedStreamShutdownObserver {
    fn owner_shutting_down(&self, _reason: Option<String>) {
        let _ = self.poller.wake();
    }
}

#[cfg(windows)]
struct WindowsConnectedStreamWait {
    poller: HostEventPoller,
    token: HostEventToken,
    socket: RawSocket,
    _shutdown_observer: Arc<WindowsConnectedStreamShutdownObserver>,
}

#[cfg(windows)]
fn connected_stream_poller_registry()
-> &'static Mutex<BTreeMap<usize, WindowsConnectedStreamPollerState>> {
    static REGISTRY: OnceLock<Mutex<BTreeMap<usize, WindowsConnectedStreamPollerState>>> =
        OnceLock::new();
    REGISTRY.get_or_init(|| Mutex::new(BTreeMap::new()))
}

#[cfg(windows)]
fn socket_as_handle(socket: RawSocket) -> RawHandle {
    socket as RawHandle
}

#[cfg(windows)]
fn begin_connected_stream_wait(
    owner: &VThread,
    stream: &TcpStream,
    operation: HostNetOperationKind,
    interest: HostEventInterest,
) -> io::Result<WindowsConnectedStreamWait> {
    if owner_is_shutting_down(owner) {
        return Err(owner_shutdown_interrupt_error(operation));
    }
    let socket = stream.as_raw_socket();
    let socket_key = socket as usize;
    let token = HostEventToken::new(socket_key as u64);

    let (poller, token) = {
        let mut registry = connected_stream_poller_registry()
            .lock()
            .expect("connected-stream IOCP registry mutex poisoned");
        if let Some(entry) = registry.get_mut(&socket_key) {
            entry.poller.reregister_handle(
                entry.token,
                socket_as_handle(socket),
                interest.with_one_shot(true),
            )?;
            (entry.poller.clone(), entry.token)
        } else {
            let poller = HostEventPoller::new("host_net.connected_stream")?;
            poller.register_handle(
                token,
                socket_as_handle(socket),
                interest.with_one_shot(true),
            )?;
            registry.insert(
                socket_key,
                WindowsConnectedStreamPollerState {
                    poller: poller.clone(),
                    token,
                },
            );
            (poller, token)
        }
    };

    let shutdown_observer = Arc::new(WindowsConnectedStreamShutdownObserver {
        poller: poller.clone(),
    });
    let shutdown_observer_dyn: Arc<dyn VThreadShutdownObserver> = shutdown_observer.clone();
    owner.register_shutdown_observer(Arc::downgrade(&shutdown_observer_dyn));
    Ok(WindowsConnectedStreamWait {
        poller,
        token,
        socket,
        _shutdown_observer: shutdown_observer,
    })
}

#[cfg(windows)]
fn release_connected_stream_wait(stream: &TcpStream) {
    let socket_key = stream.as_raw_socket() as usize;
    let removed = connected_stream_poller_registry()
        .lock()
        .expect("connected-stream IOCP registry mutex poisoned")
        .remove(&socket_key);
    if let Some(state) = removed {
        let _ = state.poller.deregister_handle(state.token);
    }
}

#[cfg(windows)]
fn submit_overlapped_socket_operation(result: i32) -> io::Result<bool> {
    match result {
        0 => Ok(false),
        SOCKET_ERROR => {
            let error_code = unsafe { WSAGetLastError() };
            if error_code == ERROR_IO_PENDING {
                Ok(true)
            } else {
                Err(io::Error::from_raw_os_error(error_code))
            }
        }
        unexpected => Err(io::Error::other(format!(
            "unexpected Windows socket operation result {unexpected}"
        ))),
    }
}

#[cfg(windows)]
fn cancel_overlapped_socket_operation(
    socket: RawSocket,
    overlapped: &mut WindowsOverlapped,
) -> io::Result<()> {
    let cancelled = unsafe {
        CancelIoEx(
            socket_as_handle(socket),
            (overlapped as *mut WindowsOverlapped).cast::<c_void>(),
        )
    };
    if cancelled != 0 {
        return Ok(());
    }
    let error = io::Error::last_os_error();
    match error.raw_os_error() {
        Some(ERROR_NOT_FOUND | ERROR_OPERATION_ABORTED) => Ok(()),
        _ => Err(error),
    }
}

#[cfg(windows)]
fn wait_for_overlapped_socket_completion(
    owner: &VThread,
    poller: &HostEventPoller,
    token: HostEventToken,
    socket: RawSocket,
    operation: HostNetOperationKind,
    overlapped: &mut WindowsOverlapped,
    completion_flags: &mut u32,
) -> io::Result<u32> {
    let mut cancel_requested = false;
    loop {
        if owner_is_shutting_down(owner) && !cancel_requested {
            cancel_overlapped_socket_operation(socket, overlapped)?;
            cancel_requested = true;
        }
        let events = poller.poll(None)?;
        if owner_is_shutting_down(owner) && !cancel_requested {
            cancel_overlapped_socket_operation(socket, overlapped)?;
            cancel_requested = true;
        }
        for event in events {
            if event.is_wake() || event.token != token {
                continue;
            }

            let mut transferred = 0u32;
            let completed = unsafe {
                WSAGetOverlappedResult(socket, overlapped, &mut transferred, 0, completion_flags)
            };
            if completed == 0 {
                let error_code = unsafe { WSAGetLastError() };
                if cancel_requested && error_code == ERROR_OPERATION_ABORTED {
                    return Err(owner_shutdown_interrupt_error(operation));
                }
                return Err(io::Error::from_raw_os_error(error_code));
            }
            if cancel_requested {
                return Err(owner_shutdown_interrupt_error(operation));
            }
            return Ok(transferred);
        }
    }
}

#[cfg(windows)]
fn read_connected_stream_iocp(
    owner: &VThread,
    stream: &TcpStream,
    bytes: &mut [u8],
    readiness_waits: &mut u64,
) -> io::Result<usize> {
    if bytes.is_empty() {
        return Ok(0);
    }
    let wait = begin_connected_stream_wait(
        owner,
        stream,
        HostNetOperationKind::ReadTcp,
        HostEventInterest::readable(),
    )?;
    let mut overlapped = WindowsOverlapped::default();
    let mut flags = 0u32;
    let mut buffer = WindowsWsabuf::from_mut_slice(bytes)?;
    let pending = submit_overlapped_socket_operation(unsafe {
        WSARecv(
            wait.socket,
            &mut buffer,
            1,
            std::ptr::null_mut(),
            &mut flags,
            &mut overlapped,
            None,
        )
    })?;
    if pending {
        *readiness_waits = readiness_waits
            .checked_add(1)
            .expect("host network readiness wait counter overflowed");
    }
    wait_for_overlapped_socket_completion(
        owner,
        &wait.poller,
        wait.token,
        wait.socket,
        HostNetOperationKind::ReadTcp,
        &mut overlapped,
        &mut flags,
    )
    .map(|bytes| bytes as usize)
}

#[cfg(windows)]
fn write_connected_stream_iocp(
    owner: &VThread,
    stream: &TcpStream,
    bytes: &[u8],
    readiness_waits: &mut u64,
) -> io::Result<usize> {
    if bytes.is_empty() {
        return Ok(0);
    }
    let wait = begin_connected_stream_wait(
        owner,
        stream,
        HostNetOperationKind::WriteTcp,
        HostEventInterest::writable(),
    )?;
    let mut written = 0usize;
    let result = loop {
        let mut overlapped = WindowsOverlapped::default();
        let mut flags = 0u32;
        let mut buffer = WindowsWsabuf::from_slice(&bytes[written..])?;
        let pending = submit_overlapped_socket_operation(unsafe {
            WSASend(
                wait.socket,
                &mut buffer,
                1,
                std::ptr::null_mut(),
                0,
                &mut overlapped,
                None,
            )
        })?;
        if pending {
            *readiness_waits = readiness_waits
                .checked_add(1)
                .expect("host network readiness wait counter overflowed");
        }
        let chunk_len = wait_for_overlapped_socket_completion(
            owner,
            &wait.poller,
            wait.token,
            wait.socket,
            HostNetOperationKind::WriteTcp,
            &mut overlapped,
            &mut flags,
        )? as usize;
        if chunk_len == 0 {
            break Err(io::Error::new(
                io::ErrorKind::WriteZero,
                "host network steady-state write made no forward progress",
            ));
        }
        written = written
            .checked_add(chunk_len)
            .expect("host network steady-state write byte counter overflowed");
        if written >= bytes.len() {
            break Ok(written);
        }
    };
    result
}

#[cfg(windows)]
fn read_connected_stream(
    owner: &VThread,
    stream: &mut TcpStream,
    max_bytes: usize,
) -> io::Result<HostNetOutcome<Vec<u8>>> {
    let mut bytes = vec![0u8; max_bytes];
    let mut readiness_waits = 0;
    let read_len = read_connected_stream_iocp(owner, stream, &mut bytes, &mut readiness_waits)?;
    bytes.truncate(read_len);
    Ok(HostNetOutcome {
        value: bytes,
        bytes_transferred: Some(read_len as u64),
        resolved_addresses: None,
        readiness_waits,
    })
}

#[cfg(not(windows))]
fn read_connected_stream(
    owner: &VThread,
    stream: &mut TcpStream,
    max_bytes: usize,
) -> io::Result<HostNetOutcome<Vec<u8>>> {
    let mut bytes = vec![0u8; max_bytes];
    let mut readiness_waits = 0;
    loop {
        match stream.read(&mut bytes) {
            Ok(read_len) => {
                bytes.truncate(read_len);
                return Ok(HostNetOutcome {
                    value: bytes,
                    bytes_transferred: Some(read_len as u64),
                    resolved_addresses: None,
                    readiness_waits,
                });
            }
            #[cfg(unix)]
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                wait_for_connected_stream_ready(
                    owner,
                    stream,
                    HostNetOperationKind::ReadTcp,
                    HostEventInterest::readable(),
                    &mut readiness_waits,
                )?;
            }
            Err(error) => return Err(error),
        }
    }
}

#[cfg(windows)]
fn write_connected_stream(
    owner: &VThread,
    stream: &mut TcpStream,
    bytes: &[u8],
) -> io::Result<HostNetOutcome<usize>> {
    let mut readiness_waits = 0;
    let written = write_connected_stream_iocp(owner, stream, bytes, &mut readiness_waits)?;
    Ok(HostNetOutcome {
        value: written,
        bytes_transferred: Some(written as u64),
        resolved_addresses: None,
        readiness_waits,
    })
}

#[cfg(not(windows))]
fn write_connected_stream(
    owner: &VThread,
    stream: &mut TcpStream,
    bytes: &[u8],
) -> io::Result<HostNetOutcome<usize>> {
    let mut written = 0usize;
    let mut readiness_waits = 0;
    while written < bytes.len() {
        match stream.write(&bytes[written..]) {
            Ok(0) => {
                return Err(io::Error::new(
                    io::ErrorKind::WriteZero,
                    "host network steady-state write made no forward progress",
                ));
            }
            Ok(chunk_len) => {
                written = written
                    .checked_add(chunk_len)
                    .expect("host network steady-state write byte counter overflowed");
            }
            #[cfg(unix)]
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                wait_for_connected_stream_ready(
                    owner,
                    stream,
                    HostNetOperationKind::WriteTcp,
                    HostEventInterest::writable(),
                    &mut readiness_waits,
                )?;
            }
            Err(error) => return Err(error),
        }
    }
    Ok(HostNetOutcome {
        value: written,
        bytes_transferred: Some(written as u64),
        resolved_addresses: None,
        readiness_waits,
    })
}

fn closed_stream_error(handle_id: u64, target: &str, operation: HostNetOperationKind) -> io::Error {
    io::Error::new(
        io::ErrorKind::BrokenPipe,
        format!(
            "host TCP stream handle {handle_id} for {target} is already closed during {}",
            operation.detail()
        ),
    )
}

fn is_http_token_byte(byte: u8) -> bool {
    byte.is_ascii_alphanumeric()
        || matches!(
            byte,
            b'!' | b'#' | b'$' | b'%' | b'&' | b'\'' | b'*' | b'+' | b'-' | b'.' | b'^'
                | b'_' | b'`' | b'|' | b'~'
        )
}

fn validate_host_http_method(method: &str) -> io::Result<()> {
    if method.is_empty() || !method.bytes().all(is_http_token_byte) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("host HTTP request method {:?} is not a valid HTTP token", method),
        ));
    }
    Ok(())
}

fn validate_host_http_url(url: &str) -> io::Result<Url> {
    let parsed = Url::parse(url).map_err(|error| {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("host HTTP request URL {:?} is invalid: {error}", url),
        )
    })?;
    if !matches!(parsed.scheme(), "http" | "https") {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!(
                "host HTTP request URL {:?} must use http:// or https://",
                url
            ),
        ));
    }
    if parsed.host_str().is_none() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("host HTTP request URL {:?} must include a host", url),
        ));
    }
    Ok(parsed)
}

fn perform_host_http_request(request: HostHttpRequest) -> io::Result<HostNetOutcome<HostHttpResponse>> {
    let _parsed_url = validate_host_http_url(&request.url)?;
    validate_host_http_method(&request.method)?;

    let agent = ureq::AgentBuilder::new()
        .timeout_connect(request.connect_timeout)
        .timeout_read(request.io_timeout)
        .timeout_write(request.io_timeout)
        .redirects(5)
        .build();
    let request_body_len = request.body.len();
    let mut http_request = agent.request(request.method.as_str(), request.url.as_str());
    http_request = http_request.set("User-Agent", "ts4/0.1");
    http_request = http_request.set("Accept", "*/*");

    let response = if request.body.is_empty() {
        http_request.call()
    } else {
        http_request.send_bytes(&request.body)
    };
    let response = match response {
        Ok(response) => response,
        Err(ureq::Error::Status(_, response)) => response,
        Err(ureq::Error::Transport(error)) => {
            return Err(io::Error::new(
                io::ErrorKind::Other,
                format!("host HTTP request to {} failed: {error}", request.url),
            ));
        }
    };

    let status_code = response.status();
    let status_text = response.status_text().to_string();
    let mut headers = Vec::new();
    let mut header_bytes = 0usize;
    for name in response.headers_names() {
        let value = response.all(&name).join(", ");
        header_bytes = header_bytes
            .checked_add(name.len())
            .and_then(|count| count.checked_add(value.len()))
            .and_then(|count| count.checked_add(4))
            .ok_or_else(|| {
                io::Error::new(
                    io::ErrorKind::InvalidData,
                    "host HTTP response header size overflowed usize",
                )
            })?;
        if header_bytes > request.max_response_header_bytes {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!(
                    "host HTTP response headers exceeded {} bytes",
                    request.max_response_header_bytes
                ),
            ));
        }
        headers.push((name, value));
    }

    let mut body = Vec::new();
    let body_limit = u64::try_from(request.max_response_body_bytes)
        .unwrap_or(u64::MAX.saturating_sub(1))
        .saturating_add(1);
    response.into_reader().take(body_limit).read_to_end(&mut body)?;
    if body.len() > request.max_response_body_bytes {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!(
                "host HTTP response body exceeded {} bytes",
                request.max_response_body_bytes
            ),
        ));
    }

    let bytes_transferred = request_body_len
        .checked_add(body.len())
        .and_then(|count| u64::try_from(count).ok());
    Ok(HostNetOutcome {
        value: HostHttpResponse {
            url: request.url,
            status_code,
            status_text,
            headers,
            body,
        },
        bytes_transferred,
        resolved_addresses: None,
        readiness_waits: 0,
    })
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HostDnsLookup {
    pub query: String,
    pub addresses: Vec<SocketAddr>,
}

struct HostTcpListenerState {
    listener: Option<TcpListener>,
}

struct HostTcpListenerInner {
    handle_id: u64,
    bind_target: String,
    local_addr: SocketAddr,
    state: Mutex<HostTcpListenerState>,
}

#[derive(Clone)]
pub struct HostTcpListenerHandle {
    inner: Arc<HostTcpListenerInner>,
}

impl fmt::Debug for HostTcpListenerHandle {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("HostTcpListenerHandle")
            .field("handle_id", &self.id())
            .field("bind_target", &self.bind_target())
            .field("local_addr", &self.local_addr())
            .field("closed", &self.is_closed())
            .finish()
    }
}

impl HostTcpListenerHandle {
    fn new(
        handle_id: u64,
        bind_target: String,
        local_addr: SocketAddr,
        listener: TcpListener,
    ) -> Self {
        Self {
            inner: Arc::new(HostTcpListenerInner {
                handle_id,
                bind_target,
                local_addr,
                state: Mutex::new(HostTcpListenerState {
                    listener: Some(listener),
                }),
            }),
        }
    }

    pub fn id(&self) -> u64 {
        self.inner.handle_id
    }

    pub fn bind_target(&self) -> &str {
        &self.inner.bind_target
    }

    pub fn local_addr(&self) -> SocketAddr {
        self.inner.local_addr
    }

    pub fn is_closed(&self) -> bool {
        self.inner
            .state
            .lock()
            .expect("host TCP listener state mutex poisoned")
            .listener
            .is_none()
    }

    pub fn description(&self) -> String {
        format!("{} ({})", self.local_addr(), self.bind_target())
    }

    fn with_listener<T>(
        &self,
        operation: HostNetOperationKind,
        action: impl FnOnce(&TcpListener) -> io::Result<HostNetOutcome<T>>,
    ) -> io::Result<HostNetOutcome<T>> {
        let state = self
            .inner
            .state
            .lock()
            .expect("host TCP listener state mutex poisoned");
        let Some(listener) = state.listener.as_ref() else {
            return Err(closed_listener_error(
                self.id(),
                &self.inner.bind_target,
                operation,
            ));
        };
        action(listener)
    }

    fn close(&self) -> io::Result<HostNetOutcome<()>> {
        let mut state = self
            .inner
            .state
            .lock()
            .expect("host TCP listener state mutex poisoned");
        let Some(listener) = state.listener.take() else {
            return Err(closed_listener_error(
                self.id(),
                &self.inner.bind_target,
                HostNetOperationKind::CloseTcpListener,
            ));
        };
        drop(listener);
        Ok(HostNetOutcome::without_bytes(()))
    }
}

struct HostTcpStreamState {
    stream: Option<TcpStream>,
    next_ordered_sequence: u64,
    ordered_turn: u64,
    skipped_sequences: BTreeSet<u64>,
    pending_write_bytes: usize,
    pending_write_operations: usize,
    backpressure: HostTcpStreamBackpressureConfig,
    backpressured: bool,
    drain_notifications: u64,
}

struct HostTcpStreamInner {
    handle_id: u64,
    target: String,
    local_addr: SocketAddr,
    peer_addr: SocketAddr,
    state: Mutex<HostTcpStreamState>,
    ordered_ops: Condvar,
}

#[cfg(windows)]
impl Drop for HostTcpStreamInner {
    fn drop(&mut self) {
        let state = self
            .state
            .get_mut()
            .expect("host TCP stream state mutex poisoned during drop");
        if let Some(stream) = state.stream.as_ref() {
            release_connected_stream_wait(stream);
        }
    }
}

#[derive(Clone)]
pub struct HostTcpStreamHandle {
    inner: Arc<HostTcpStreamInner>,
}

impl fmt::Debug for HostTcpStreamHandle {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("HostTcpStreamHandle")
            .field("handle_id", &self.id())
            .field("target", &self.target())
            .field("local_addr", &self.local_addr())
            .field("peer_addr", &self.peer_addr())
            .field("closed", &self.is_closed())
            .finish()
    }
}

impl HostTcpStreamHandle {
    fn new(
        handle_id: u64,
        target: String,
        local_addr: SocketAddr,
        peer_addr: SocketAddr,
        stream: TcpStream,
    ) -> Self {
        Self {
            inner: Arc::new(HostTcpStreamInner {
                handle_id,
                target,
                local_addr,
                peer_addr,
                state: Mutex::new(HostTcpStreamState {
                    stream: Some(stream),
                    next_ordered_sequence: 0,
                    ordered_turn: 0,
                    skipped_sequences: BTreeSet::new(),
                    pending_write_bytes: 0,
                    pending_write_operations: 0,
                    backpressure: HostTcpStreamBackpressureConfig::default(),
                    backpressured: false,
                    drain_notifications: 0,
                }),
                ordered_ops: Condvar::new(),
            }),
        }
    }

    pub fn id(&self) -> u64 {
        self.inner.handle_id
    }

    pub fn target(&self) -> &str {
        &self.inner.target
    }

    pub fn local_addr(&self) -> SocketAddr {
        self.inner.local_addr
    }

    pub fn peer_addr(&self) -> SocketAddr {
        self.inner.peer_addr
    }

    pub fn is_closed(&self) -> bool {
        self.inner
            .state
            .lock()
            .expect("host TCP stream state mutex poisoned")
            .stream
            .is_none()
    }

    pub fn set_write_backpressure_limits(
        &self,
        high_watermark_bytes: usize,
        low_watermark_bytes: usize,
    ) -> Result<(), HostTcpStreamBackpressureConfigError> {
        self.set_write_backpressure_config(HostTcpStreamBackpressureConfig::new(
            high_watermark_bytes,
            low_watermark_bytes,
        )?);
        Ok(())
    }

    pub fn set_write_backpressure_config(&self, config: HostTcpStreamBackpressureConfig) {
        let should_notify = {
            let mut state = self
                .inner
                .state
                .lock()
                .expect("host TCP stream state mutex poisoned");
            state.backpressure = config;
            state.refresh_backpressure_after_config_change()
        };
        if should_notify {
            self.inner.ordered_ops.notify_all();
        }
    }

    pub fn backpressure_snapshot(&self) -> HostTcpStreamBackpressureSnapshot {
        self.inner
            .state
            .lock()
            .expect("host TCP stream state mutex poisoned")
            .backpressure_snapshot()
    }

    pub fn wait_for_backpressure_relief(&self, timeout: Option<Duration>) -> bool {
        let mut state = self
            .inner
            .state
            .lock()
            .expect("host TCP stream state mutex poisoned");
        if !state.backpressured {
            return true;
        }
        let Some(timeout) = timeout else {
            while state.backpressured {
                state = self
                    .inner
                    .ordered_ops
                    .wait(state)
                    .expect("host TCP stream state mutex poisoned while waiting for drain");
            }
            return true;
        };

        let deadline = Instant::now() + timeout;
        while state.backpressured {
            let now = Instant::now();
            if now >= deadline {
                return false;
            }
            let remaining = deadline.saturating_duration_since(now);
            let (next_state, wait_result) = self
                .inner
                .ordered_ops
                .wait_timeout(state, remaining)
                .expect("host TCP stream state mutex poisoned while waiting for drain");
            state = next_state;
            if wait_result.timed_out() && state.backpressured {
                return false;
            }
        }
        true
    }

    fn with_stream<T>(
        &self,
        operation: HostNetOperationKind,
        action: impl FnOnce(&mut TcpStream) -> io::Result<HostNetOutcome<T>>,
    ) -> io::Result<HostNetOutcome<T>> {
        let mut state = self
            .inner
            .state
            .lock()
            .expect("host TCP stream state mutex poisoned");
        let Some(stream) = state.stream.as_mut() else {
            return Err(closed_stream_error(
                self.id(),
                &self.inner.target,
                operation,
            ));
        };
        action(stream)
    }

    fn reserve_ordered_operation(
        &self,
        pending_write_bytes: usize,
    ) -> HostTcpStreamOperationReservation {
        let mut state = self
            .inner
            .state
            .lock()
            .expect("host TCP stream state mutex poisoned");
        state.reserve_ordered_operation(pending_write_bytes)
    }

    fn cancel_ordered_operation(&self, reservation: HostTcpStreamOperationReservation) {
        {
            let mut state = self
                .inner
                .state
                .lock()
                .expect("host TCP stream state mutex poisoned");
            state.cancel_ordered_operation(reservation);
        }
        self.inner.ordered_ops.notify_all();
    }

    fn run_ordered_operation<T>(
        &self,
        reservation: HostTcpStreamOperationReservation,
        action: impl FnOnce(&mut HostTcpStreamState) -> io::Result<HostNetOutcome<T>>,
    ) -> io::Result<HostNetOutcome<T>> {
        let result = {
            let mut state = self
                .inner
                .state
                .lock()
                .expect("host TCP stream state mutex poisoned");
            while reservation.sequence != state.ordered_turn {
                state = self.inner.ordered_ops.wait(state).expect(
                    "host TCP stream state mutex poisoned while waiting for ordered stream turn",
                );
            }
            let result = action(&mut state);
            state.finish_ordered_operation(reservation);
            result
        };
        self.inner.ordered_ops.notify_all();
        result
    }
}

impl HostTcpStreamState {
    fn reserve_ordered_operation(
        &mut self,
        pending_write_bytes: usize,
    ) -> HostTcpStreamOperationReservation {
        let sequence = self.next_ordered_sequence;
        self.next_ordered_sequence = self
            .next_ordered_sequence
            .checked_add(1)
            .expect("host TCP stream ordered-operation sequence overflowed");
        if pending_write_bytes != 0 {
            self.pending_write_bytes = self
                .pending_write_bytes
                .checked_add(pending_write_bytes)
                .expect("host TCP stream pending-write bytes overflowed");
            self.pending_write_operations = self
                .pending_write_operations
                .checked_add(1)
                .expect("host TCP stream pending-write operation counter overflowed");
            if self.pending_write_bytes > self.backpressure.high_watermark_bytes {
                self.backpressured = true;
            }
        }
        HostTcpStreamOperationReservation {
            sequence,
            pending_write_bytes,
        }
    }

    fn cancel_ordered_operation(&mut self, reservation: HostTcpStreamOperationReservation) {
        self.skipped_sequences.insert(reservation.sequence);
        self.release_backpressure_tracking(reservation.pending_write_bytes);
        self.advance_ordered_turn();
    }

    fn finish_ordered_operation(&mut self, reservation: HostTcpStreamOperationReservation) {
        debug_assert_eq!(
            reservation.sequence, self.ordered_turn,
            "ordered stream operations must complete in sequence order"
        );
        self.ordered_turn = self
            .ordered_turn
            .checked_add(1)
            .expect("host TCP stream ordered-turn counter overflowed");
        self.release_backpressure_tracking(reservation.pending_write_bytes);
        self.advance_ordered_turn();
    }

    fn release_backpressure_tracking(&mut self, pending_write_bytes: usize) {
        if pending_write_bytes == 0 {
            return;
        }
        self.pending_write_bytes = self
            .pending_write_bytes
            .checked_sub(pending_write_bytes)
            .expect("host TCP stream pending-write bytes underflowed");
        self.pending_write_operations = self
            .pending_write_operations
            .checked_sub(1)
            .expect("host TCP stream pending-write operation counter underflowed");
        if self.backpressured && self.pending_write_bytes <= self.backpressure.low_watermark_bytes {
            self.backpressured = false;
            self.drain_notifications = self
                .drain_notifications
                .checked_add(1)
                .expect("host TCP stream drain-notification counter overflowed");
        }
    }

    fn advance_ordered_turn(&mut self) {
        while self.skipped_sequences.remove(&self.ordered_turn) {
            self.ordered_turn = self
                .ordered_turn
                .checked_add(1)
                .expect("host TCP stream ordered-turn counter overflowed");
        }
    }

    fn refresh_backpressure_after_config_change(&mut self) -> bool {
        let was_backpressured = self.backpressured;
        if self.pending_write_bytes > self.backpressure.high_watermark_bytes {
            self.backpressured = true;
        } else if self.pending_write_bytes <= self.backpressure.low_watermark_bytes {
            self.backpressured = false;
        }
        if was_backpressured && !self.backpressured {
            self.drain_notifications = self
                .drain_notifications
                .checked_add(1)
                .expect("host TCP stream drain-notification counter overflowed");
            return true;
        }
        false
    }

    fn backpressure_snapshot(&self) -> HostTcpStreamBackpressureSnapshot {
        HostTcpStreamBackpressureSnapshot {
            pending_write_bytes: self.pending_write_bytes,
            pending_write_operations: self.pending_write_operations,
            high_watermark_bytes: self.backpressure.high_watermark_bytes,
            low_watermark_bytes: self.backpressure.low_watermark_bytes,
            is_backpressured: self.backpressured,
            drain_notifications: self.drain_notifications,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct HostTcpStreamOperationReservation {
    sequence: u64,
    pending_write_bytes: usize,
}

#[derive(Clone, Debug)]
pub struct HostTcpAcceptedConnection {
    pub listener_local_addr: SocketAddr,
    pub peer_addr: SocketAddr,
    pub stream: HostTcpStreamHandle,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HostNetTaskState {
    Queued,
    Running,
    CallbackQueued,
    Completed,
    Cancelled,
    DispatchFailed,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HostNetTaskTelemetrySnapshot {
    pub request_id: u64,
    pub operation: HostNetOperationKind,
    pub target: String,
    pub state: HostNetTaskState,
    pub worker_name: Option<String>,
    pub queue_wait: Option<Duration>,
    pub execution_time: Option<Duration>,
    pub bytes_transferred: Option<u64>,
    pub resolved_addresses: Option<u64>,
    pub readiness_waits: u64,
    pub callback_async_id: Option<u64>,
    pub callback_trigger_async_id: Option<u64>,
    pub callback_home_domain: Option<AsyncContextDomain>,
    pub last_error: Option<String>,
}

struct HostNetTaskTelemetryState {
    request_id: u64,
    operation: HostNetOperationKind,
    target: String,
    state: HostNetTaskState,
    worker_name: Option<String>,
    queue_wait: Option<Duration>,
    execution_time: Option<Duration>,
    bytes_transferred: Option<u64>,
    resolved_addresses: Option<u64>,
    readiness_waits: u64,
    callback_async_id: Option<u64>,
    callback_trigger_async_id: Option<u64>,
    callback_home_domain: Option<AsyncContextDomain>,
    last_error: Option<String>,
}

impl HostNetTaskTelemetryState {
    fn new(request_id: u64, operation: HostNetOperationKind, target: String) -> Self {
        Self {
            request_id,
            operation,
            target,
            state: HostNetTaskState::Queued,
            worker_name: None,
            queue_wait: None,
            execution_time: None,
            bytes_transferred: None,
            resolved_addresses: None,
            readiness_waits: 0,
            callback_async_id: None,
            callback_trigger_async_id: None,
            callback_home_domain: None,
            last_error: None,
        }
    }

    fn snapshot(&self) -> HostNetTaskTelemetrySnapshot {
        HostNetTaskTelemetrySnapshot {
            request_id: self.request_id,
            operation: self.operation,
            target: self.target.clone(),
            state: self.state,
            worker_name: self.worker_name.clone(),
            queue_wait: self.queue_wait,
            execution_time: self.execution_time,
            bytes_transferred: self.bytes_transferred,
            resolved_addresses: self.resolved_addresses,
            readiness_waits: self.readiness_waits,
            callback_async_id: self.callback_async_id,
            callback_trigger_async_id: self.callback_trigger_async_id,
            callback_home_domain: self.callback_home_domain,
            last_error: self.last_error.clone(),
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct HostNetRuntimeTelemetryState {
    submitted_operations: u64,
    finished_operations: u64,
    cancelled_operations: u64,
    io_failures: u64,
    dispatch_failures: u64,
    total_bytes_read: u64,
    total_bytes_written: u64,
    total_resolved_addresses: u64,
    readiness_waits: u64,
    max_queue_depth: usize,
    max_in_flight_operations: usize,
    last_queue_wait: Option<Duration>,
    max_queue_wait: Option<Duration>,
    last_execution_time: Option<Duration>,
    max_execution_time: Option<Duration>,
}

impl HostNetRuntimeTelemetryState {
    fn record_submission(&mut self, queue_depth: usize) {
        self.submitted_operations = self
            .submitted_operations
            .checked_add(1)
            .expect("host network submitted-operation counter overflowed");
        self.max_queue_depth = self.max_queue_depth.max(queue_depth);
    }

    fn record_started_operation(&mut self, in_flight_operations: usize) {
        self.max_in_flight_operations = self.max_in_flight_operations.max(in_flight_operations);
    }

    fn record_finished_operation(
        &mut self,
        kind: HostNetOperationKind,
        queue_wait: Duration,
        execution_time: Duration,
        bytes_transferred: Option<u64>,
        resolved_addresses: Option<u64>,
        readiness_waits: u64,
        io_failed: bool,
    ) {
        self.finished_operations = self
            .finished_operations
            .checked_add(1)
            .expect("host network finished-operation counter overflowed");
        if io_failed {
            self.io_failures = self
                .io_failures
                .checked_add(1)
                .expect("host network I/O failure counter overflowed");
        }
        self.last_queue_wait = Some(queue_wait);
        self.max_queue_wait = Some(
            self.max_queue_wait
                .map(|current| current.max(queue_wait))
                .unwrap_or(queue_wait),
        );
        self.last_execution_time = Some(execution_time);
        self.max_execution_time = Some(
            self.max_execution_time
                .map(|current| current.max(execution_time))
                .unwrap_or(execution_time),
        );
        self.readiness_waits = self
            .readiness_waits
            .checked_add(readiness_waits)
            .expect("host network readiness-wait counter overflowed");

        match kind {
            HostNetOperationKind::DnsLookup => {
                self.total_resolved_addresses = self
                    .total_resolved_addresses
                    .checked_add(resolved_addresses.unwrap_or(0))
                    .expect("host network resolved-address counter overflowed");
            }
            HostNetOperationKind::ReadTcp | HostNetOperationKind::HttpRequest => {
                self.total_bytes_read = self
                    .total_bytes_read
                    .checked_add(bytes_transferred.unwrap_or(0))
                    .expect("host network read-byte counter overflowed");
            }
            HostNetOperationKind::WriteTcp => {
                self.total_bytes_written = self
                    .total_bytes_written
                    .checked_add(bytes_transferred.unwrap_or(0))
                    .expect("host network write-byte counter overflowed");
            }
            HostNetOperationKind::BindTcpListener
            | HostNetOperationKind::AcceptTcp
            | HostNetOperationKind::ConnectTcp
            | HostNetOperationKind::ShutdownTcp
            | HostNetOperationKind::CloseTcpStream
            | HostNetOperationKind::CloseTcpListener => {}
        }
    }

    fn record_dispatch_failure(&mut self) {
        self.dispatch_failures = self
            .dispatch_failures
            .checked_add(1)
            .expect("host network dispatch-failure counter overflowed");
    }

    fn record_cancelled_operation(&mut self, queue_wait: Duration) {
        self.finished_operations = self
            .finished_operations
            .checked_add(1)
            .expect("host network finished-operation counter overflowed");
        self.cancelled_operations = self
            .cancelled_operations
            .checked_add(1)
            .expect("host network cancelled-operation counter overflowed");
        self.last_queue_wait = Some(queue_wait);
        self.max_queue_wait = Some(
            self.max_queue_wait
                .map(|current| current.max(queue_wait))
                .unwrap_or(queue_wait),
        );
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HostNetRuntimeTelemetrySnapshot {
    pub worker_count: usize,
    pub queued_operations: usize,
    pub in_flight_operations: usize,
    pub submitted_operations: u64,
    pub finished_operations: u64,
    pub cancelled_operations: u64,
    pub io_failures: u64,
    pub dispatch_failures: u64,
    pub total_bytes_read: u64,
    pub total_bytes_written: u64,
    pub total_resolved_addresses: u64,
    pub readiness_waits: u64,
    pub max_queue_depth: usize,
    pub max_in_flight_operations: usize,
    pub last_queue_wait: Option<Duration>,
    pub max_queue_wait: Option<Duration>,
    pub last_execution_time: Option<Duration>,
    pub max_execution_time: Option<Duration>,
}

pub struct HostNetTask<T> {
    operation: HostNetOperationKind,
    target: String,
    completion: HostAsyncCompletion,
    telemetry: Arc<Mutex<HostNetTaskTelemetryState>>,
    control: Arc<HostNetTaskControl<T>>,
    result_rx: mpsc::Receiver<Result<T, HostNetError>>,
}

#[derive(Clone)]
struct HostNetOrderedStreamReservation {
    stream: HostTcpStreamHandle,
    reservation: HostTcpStreamOperationReservation,
}

fn take_ordered_stream_reservation(
    slot: &Option<Arc<Mutex<Option<HostNetOrderedStreamReservation>>>>,
) -> Option<HostNetOrderedStreamReservation> {
    slot.as_ref().and_then(|slot| {
        slot.lock()
            .expect("host network ordered-stream reservation mutex poisoned")
            .take()
    })
}

impl<T> HostNetTask<T> {
    pub fn operation(&self) -> HostNetOperationKind {
        self.operation
    }

    pub fn target(&self) -> &str {
        &self.target
    }

    pub fn completion(&self) -> &HostAsyncCompletion {
        &self.completion
    }

    pub fn completion_telemetry(&self) -> HostAsyncCompletionTelemetrySnapshot {
        self.completion.telemetry_snapshot()
    }

    pub fn telemetry_snapshot(&self) -> HostNetTaskTelemetrySnapshot {
        self.telemetry
            .lock()
            .expect("host network task telemetry mutex poisoned")
            .snapshot()
    }

    pub fn cancel_pending(&self, reason: Option<String>) -> bool
    where
        T: Send + 'static,
    {
        self.control.cancel_pending(reason)
    }

    pub fn join(&self) -> Result<T, HostNetError> {
        match self.result_rx.recv() {
            Ok(result) => result,
            Err(_) => Err(HostNetError::ResultChannelClosed),
        }
    }

    pub fn join_timeout(&self, timeout: Duration) -> Result<T, HostNetJoinError> {
        match self.result_rx.recv_timeout(timeout) {
            Ok(result) => result.map_err(HostNetJoinError::Task),
            Err(mpsc::RecvTimeoutError::Timeout) => Err(HostNetJoinError::Timeout),
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                Err(HostNetJoinError::Task(HostNetError::ResultChannelClosed))
            }
        }
    }
}

struct HostNetTaskControl<T> {
    request_id: u64,
    completion: HostAsyncCompletion,
    telemetry: Arc<Mutex<HostNetTaskTelemetryState>>,
    shared: std::sync::Weak<HostNetRuntimeShared>,
    ordered_stream_reservation: Option<Arc<Mutex<Option<HostNetOrderedStreamReservation>>>>,
    result_tx: Mutex<Option<mpsc::Sender<Result<T, HostNetError>>>>,
}

impl<T> HostNetTaskControl<T> {
    fn send_result(&self, result: Result<T, HostNetError>) {
        if let Some(result_tx) = self
            .result_tx
            .lock()
            .expect("host network task result mutex poisoned")
            .take()
        {
            let _ = result_tx.send(result);
        }
    }

    fn finish_cancelled(&self, queue_wait: Duration, reason: Option<String>) {
        if let Some(ordered) = take_ordered_stream_reservation(&self.ordered_stream_reservation) {
            ordered.stream.cancel_ordered_operation(ordered.reservation);
        }
        let error = HostNetError::Cancelled {
            reason: reason.clone(),
        };
        {
            let mut telemetry = self
                .telemetry
                .lock()
                .expect("host network task telemetry mutex poisoned");
            telemetry.state = HostNetTaskState::Cancelled;
            telemetry.queue_wait = Some(queue_wait);
            telemetry.execution_time = None;
            telemetry.bytes_transferred = None;
            telemetry.resolved_addresses = None;
            telemetry.last_error = Some(error.to_string());
        }
        let _ = self.completion.close(reason);
        self.send_result(Err(error));
    }
}

impl<T> HostNetTaskControl<T>
where
    T: Send + 'static,
{
    fn cancel_pending(&self, reason: Option<String>) -> bool {
        let Some(shared) = self.shared.upgrade() else {
            return false;
        };
        shared.cancel_queued_request(self.request_id, reason)
    }
}

pub struct HostNetRuntime {
    shared: Arc<HostNetRuntimeShared>,
    workers: Vec<JoinHandle<()>>,
}

impl HostNetRuntime {
    pub fn new() -> Result<Self, HostNetRuntimeInitError> {
        Self::with_worker_count(default_worker_count())
    }

    pub fn with_worker_count(worker_count: usize) -> Result<Self, HostNetRuntimeInitError> {
        if worker_count == 0 {
            return Err(HostNetRuntimeInitError::ZeroWorkers);
        }
        let shared = Arc::new(HostNetRuntimeShared::new(worker_count));
        let mut workers = Vec::with_capacity(worker_count);
        for worker_index in 0..worker_count {
            let worker_name = format!("ts4-host-net-{worker_index}");
            let worker_shared = shared.clone();
            let spawn_result = thread::Builder::new()
                .name(worker_name.clone())
                .spawn(move || host_net_worker(worker_shared, worker_name));
            match spawn_result {
                Ok(handle) => workers.push(handle),
                Err(error) => {
                    shared.begin_shutdown();
                    for worker in workers {
                        let _ = worker.join();
                    }
                    return Err(HostNetRuntimeInitError::Spawn(error));
                }
            }
        }
        Ok(Self { shared, workers })
    }

    pub fn telemetry_snapshot(&self) -> HostNetRuntimeTelemetrySnapshot {
        self.shared.telemetry_snapshot()
    }

    pub fn lookup_host(
        &self,
        owner: &VThread,
        host: impl Into<String>,
        port: u16,
    ) -> Result<HostNetTask<HostDnsLookup>, HostNetSubmitError> {
        let host = host.into();
        let query = format!("{host}:{port}");
        self.submit(
            owner,
            HostNetOperationKind::DnsLookup,
            query.clone(),
            None,
            move |_| {
                let mut addresses = (host.as_str(), port).to_socket_addrs()?.collect::<Vec<_>>();
                addresses.sort();
                addresses.dedup();
                let resolved_addresses = addresses.len() as u64;
                Ok(HostNetOutcome {
                    value: HostDnsLookup { query, addresses },
                    bytes_transferred: None,
                    resolved_addresses: Some(resolved_addresses),
                    readiness_waits: 0,
                })
            },
        )
    }

    pub fn bind_tcp_listener(
        &self,
        owner: &VThread,
        bind_target: impl Into<String>,
    ) -> Result<HostNetTask<HostTcpListenerHandle>, HostNetSubmitError> {
        let bind_target = bind_target.into();
        let handle_id = self.shared.allocate_handle_id();
        self.submit(
            owner,
            HostNetOperationKind::BindTcpListener,
            bind_target.clone(),
            None,
            move |_| {
                let listener = TcpListener::bind(bind_target.as_str())?;
                let local_addr = listener.local_addr()?;
                Ok(HostNetOutcome {
                    value: HostTcpListenerHandle::new(
                        handle_id,
                        bind_target.clone(),
                        local_addr,
                        listener,
                    ),
                    bytes_transferred: None,
                    resolved_addresses: None,
                    readiness_waits: 0,
                })
            },
        )
    }

    pub fn http_request(
        &self,
        owner: &VThread,
        request: HostHttpRequest,
    ) -> Result<HostNetTask<HostHttpResponse>, HostNetSubmitError> {
        self.submit(
            owner,
            HostNetOperationKind::HttpRequest,
            request.url.clone(),
            None,
            move |_| perform_host_http_request(request),
        )
    }

    pub fn accept_tcp(
        &self,
        owner: &VThread,
        listener: HostTcpListenerHandle,
    ) -> Result<HostNetTask<HostTcpAcceptedConnection>, HostNetSubmitError> {
        let target = listener.description();
        let handle_id = self.shared.allocate_handle_id();
        self.submit(
            owner,
            HostNetOperationKind::AcceptTcp,
            target,
            None,
            move |_| {
                listener.with_listener(HostNetOperationKind::AcceptTcp, |listener| {
                    let (stream, peer_addr) = listener.accept()?;
                    configure_connected_stream_for_steady_state(&stream)?;
                    let local_addr = stream.local_addr()?;
                    let target = format!("{local_addr} -> {peer_addr}");
                    Ok(HostNetOutcome {
                        value: HostTcpAcceptedConnection {
                            listener_local_addr: listener.local_addr()?,
                            peer_addr,
                            stream: HostTcpStreamHandle::new(
                                handle_id, target, local_addr, peer_addr, stream,
                            ),
                        },
                        bytes_transferred: None,
                        resolved_addresses: None,
                        readiness_waits: 0,
                    })
                })
            },
        )
    }

    pub fn connect_tcp(
        &self,
        owner: &VThread,
        target: impl Into<String>,
    ) -> Result<HostNetTask<HostTcpStreamHandle>, HostNetSubmitError> {
        let target = target.into();
        let handle_id = self.shared.allocate_handle_id();
        self.submit(
            owner,
            HostNetOperationKind::ConnectTcp,
            target.clone(),
            None,
            move |_| {
                let stream = TcpStream::connect(target.as_str())?;
                configure_connected_stream_for_steady_state(&stream)?;
                let local_addr = stream.local_addr()?;
                let peer_addr = stream.peer_addr()?;
                Ok(HostNetOutcome {
                    value: HostTcpStreamHandle::new(
                        handle_id,
                        format!("{local_addr} -> {peer_addr}"),
                        local_addr,
                        peer_addr,
                        stream,
                    ),
                    bytes_transferred: None,
                    resolved_addresses: None,
                    readiness_waits: 0,
                })
            },
        )
    }

    pub fn read_tcp(
        &self,
        owner: &VThread,
        stream: HostTcpStreamHandle,
        max_bytes: usize,
    ) -> Result<HostNetTask<Vec<u8>>, HostNetSubmitError> {
        let target = stream.target().to_string();
        let owner_for_submit = owner.clone();
        let owner_for_io = owner.clone();
        self.submit(
            &owner_for_submit,
            HostNetOperationKind::ReadTcp,
            target,
            None,
            move |_| {
                stream.with_stream(HostNetOperationKind::ReadTcp, |stream| {
                    read_connected_stream(&owner_for_io, stream, max_bytes)
                })
            },
        )
    }

    pub fn write_tcp(
        &self,
        owner: &VThread,
        stream: HostTcpStreamHandle,
        bytes: Vec<u8>,
    ) -> Result<HostNetTask<usize>, HostNetSubmitError> {
        let target = stream.target().to_string();
        let byte_len = bytes.len();
        let owner_for_submit = owner.clone();
        let owner_for_io = owner.clone();
        let ordered_stream_reservation = HostNetOrderedStreamReservation {
            stream: stream.clone(),
            reservation: stream.reserve_ordered_operation(byte_len),
        };
        self.submit(
            &owner_for_submit,
            HostNetOperationKind::WriteTcp,
            target,
            Some(ordered_stream_reservation),
            move |ordered_slot| {
                let ordered = take_ordered_stream_reservation(&ordered_slot)
                    .expect("ordered TCP write reservation should exist while task executes");
                let ordered_stream = ordered.stream.clone();
                ordered
                    .stream
                    .run_ordered_operation(ordered.reservation, move |state| {
                        let Some(stream) = state.stream.as_mut() else {
                            return Err(closed_stream_error(
                                ordered_stream.id(),
                                ordered_stream.target(),
                                HostNetOperationKind::WriteTcp,
                            ));
                        };
                        let outcome = write_connected_stream(&owner_for_io, stream, &bytes)?;
                        debug_assert_eq!(
                            outcome.value, byte_len,
                            "steady-state TCP writes should report the full byte count"
                        );
                        Ok(outcome)
                    })
            },
        )
    }

    pub fn shutdown_tcp(
        &self,
        owner: &VThread,
        stream: HostTcpStreamHandle,
        direction: HostTcpShutdown,
    ) -> Result<HostNetTask<()>, HostNetSubmitError> {
        let target = stream.target().to_string();
        let ordered_stream_reservation = HostNetOrderedStreamReservation {
            stream: stream.clone(),
            reservation: stream.reserve_ordered_operation(0),
        };
        self.submit(
            owner,
            HostNetOperationKind::ShutdownTcp,
            target,
            Some(ordered_stream_reservation),
            move |ordered_slot| {
                let ordered = take_ordered_stream_reservation(&ordered_slot)
                    .expect("ordered TCP shutdown reservation should exist while task executes");
                let ordered_stream = ordered.stream.clone();
                ordered
                    .stream
                    .run_ordered_operation(ordered.reservation, move |state| {
                        let Some(stream) = state.stream.as_mut() else {
                            return Err(closed_stream_error(
                                ordered_stream.id(),
                                ordered_stream.target(),
                                HostNetOperationKind::ShutdownTcp,
                            ));
                        };
                        stream.shutdown(direction.into_std())?;
                        Ok(HostNetOutcome::without_bytes(()))
                    })
            },
        )
    }

    pub fn close_tcp_stream(
        &self,
        owner: &VThread,
        stream: HostTcpStreamHandle,
    ) -> Result<HostNetTask<()>, HostNetSubmitError> {
        let target = stream.target().to_string();
        let ordered_stream_reservation = HostNetOrderedStreamReservation {
            stream: stream.clone(),
            reservation: stream.reserve_ordered_operation(0),
        };
        self.submit(
            owner,
            HostNetOperationKind::CloseTcpStream,
            target,
            Some(ordered_stream_reservation),
            move |ordered_slot| {
                let ordered = take_ordered_stream_reservation(&ordered_slot)
                    .expect("ordered TCP close reservation should exist while task executes");
                ordered
                    .stream
                    .run_ordered_operation(ordered.reservation, |state| {
                        let Some(stream) = state.stream.take() else {
                            return Err(closed_stream_error(
                                ordered.stream.id(),
                                ordered.stream.target(),
                                HostNetOperationKind::CloseTcpStream,
                            ));
                        };
                        #[cfg(windows)]
                        release_connected_stream_wait(&stream);
                        drop(stream);
                        Ok(HostNetOutcome::without_bytes(()))
                    })
            },
        )
    }

    pub fn close_tcp_listener(
        &self,
        owner: &VThread,
        listener: HostTcpListenerHandle,
    ) -> Result<HostNetTask<()>, HostNetSubmitError> {
        let target = listener.description();
        self.submit(
            owner,
            HostNetOperationKind::CloseTcpListener,
            target,
            None,
            move |_| listener.close(),
        )
    }

    fn submit<T, F>(
        &self,
        owner: &VThread,
        operation: HostNetOperationKind,
        target: String,
        ordered_stream_reservation: Option<HostNetOrderedStreamReservation>,
        execute: F,
    ) -> Result<HostNetTask<T>, HostNetSubmitError>
    where
        T: Send + 'static,
        F: FnOnce(
                Option<Arc<Mutex<Option<HostNetOrderedStreamReservation>>>>,
            ) -> io::Result<HostNetOutcome<T>>
            + Send
            + 'static,
    {
        let completion = HostAsyncCompletion::host_io(owner, operation.detail());
        let (result_tx, result_rx) = mpsc::channel();
        let request_id = self.shared.next_request_id()?;
        let telemetry = Arc::new(Mutex::new(HostNetTaskTelemetryState::new(
            request_id,
            operation,
            target.clone(),
        )));
        let ordered_stream_reservation =
            ordered_stream_reservation.map(|reservation| Arc::new(Mutex::new(Some(reservation))));
        let control = Arc::new(HostNetTaskControl {
            request_id,
            completion: completion.clone(),
            telemetry: telemetry.clone(),
            shared: Arc::downgrade(&self.shared),
            ordered_stream_reservation: ordered_stream_reservation.clone(),
            result_tx: Mutex::new(Some(result_tx)),
        });
        let job = Box::new(HostNetJobImpl {
            request_id,
            operation,
            submitted_at: Instant::now(),
            telemetry: telemetry.clone(),
            completion: completion.clone(),
            control: control.clone(),
            owner_async_context: owner.async_context(),
            ordered_stream_reservation,
            execute,
        }) as Box<dyn HostNetJob>;
        self.shared.enqueue(job)?;
        Ok(HostNetTask {
            operation,
            target,
            completion,
            telemetry,
            control,
            result_rx,
        })
    }
}

impl Drop for HostNetRuntime {
    fn drop(&mut self) {
        self.shared.begin_shutdown();
        for worker in self.workers.drain(..) {
            let _ = worker.join();
        }
    }
}

struct HostNetRuntimeShared {
    worker_count: usize,
    next_handle_id: AtomicU64,
    state: Mutex<HostNetRuntimeState>,
    condvar: Condvar,
}

impl HostNetRuntimeShared {
    fn new(worker_count: usize) -> Self {
        Self {
            worker_count,
            next_handle_id: AtomicU64::new(1),
            state: Mutex::new(HostNetRuntimeState::default()),
            condvar: Condvar::new(),
        }
    }

    fn allocate_handle_id(&self) -> u64 {
        self.next_handle_id.fetch_add(1, Ordering::Relaxed)
    }

    fn next_request_id(&self) -> Result<u64, HostNetSubmitError> {
        let mut state = self
            .state
            .lock()
            .expect("host network runtime state mutex poisoned");
        if state.shutting_down {
            return Err(HostNetSubmitError::ShuttingDown);
        }
        let request_id = state.next_request_id;
        state.next_request_id = state
            .next_request_id
            .checked_add(1)
            .expect("host network request-id counter overflowed");
        Ok(request_id)
    }

    fn enqueue(&self, job: Box<dyn HostNetJob>) -> Result<(), HostNetSubmitError> {
        let mut state = self
            .state
            .lock()
            .expect("host network runtime state mutex poisoned");
        if state.shutting_down {
            return Err(HostNetSubmitError::ShuttingDown);
        }
        state.queue.push_back(job);
        let queue_depth = state.queue.len();
        state.telemetry.record_submission(queue_depth);
        self.condvar.notify_one();
        Ok(())
    }

    fn cancel_queued_request(&self, request_id: u64, reason: Option<String>) -> bool {
        let cancelled_job = {
            let mut state = self
                .state
                .lock()
                .expect("host network runtime state mutex poisoned");
            let Some(index) = state
                .queue
                .iter()
                .position(|job| job.request_id() == request_id)
            else {
                return false;
            };
            state.queue.remove(index)
        };
        let Some(job) = cancelled_job else {
            return false;
        };
        job.cancel_queued(self, reason);
        true
    }

    fn next_job(&self) -> Option<Box<dyn HostNetJob>> {
        let mut state = self
            .state
            .lock()
            .expect("host network runtime state mutex poisoned");
        loop {
            if let Some(job) = state.queue.pop_front() {
                state.in_flight_operations += 1;
                let in_flight_operations = state.in_flight_operations;
                state
                    .telemetry
                    .record_started_operation(in_flight_operations);
                return Some(job);
            }
            if state.shutting_down {
                return None;
            }
            state = self
                .condvar
                .wait(state)
                .expect("host network runtime state mutex poisoned while waiting");
        }
    }

    fn finish_job(
        &self,
        operation: HostNetOperationKind,
        queue_wait: Duration,
        execution_time: Duration,
        bytes_transferred: Option<u64>,
        resolved_addresses: Option<u64>,
        readiness_waits: u64,
        io_failed: bool,
        dispatch_failed: bool,
    ) {
        let mut state = self
            .state
            .lock()
            .expect("host network runtime state mutex poisoned");
        state.in_flight_operations = state.in_flight_operations.saturating_sub(1);
        state.telemetry.record_finished_operation(
            operation,
            queue_wait,
            execution_time,
            bytes_transferred,
            resolved_addresses,
            readiness_waits,
            io_failed,
        );
        if dispatch_failed {
            state.telemetry.record_dispatch_failure();
        }
        if state.shutting_down && state.in_flight_operations == 0 && state.queue.is_empty() {
            self.condvar.notify_all();
        }
    }

    fn finish_cancelled_job(&self, queue_wait: Duration) {
        let mut state = self
            .state
            .lock()
            .expect("host network runtime state mutex poisoned");
        state.telemetry.record_cancelled_operation(queue_wait);
        if state.shutting_down && state.in_flight_operations == 0 && state.queue.is_empty() {
            self.condvar.notify_all();
        }
    }

    fn begin_shutdown(&self) {
        let mut state = self
            .state
            .lock()
            .expect("host network runtime state mutex poisoned");
        state.shutting_down = true;
        self.condvar.notify_all();
    }

    fn telemetry_snapshot(&self) -> HostNetRuntimeTelemetrySnapshot {
        let state = self
            .state
            .lock()
            .expect("host network runtime state mutex poisoned");
        HostNetRuntimeTelemetrySnapshot {
            worker_count: self.worker_count,
            queued_operations: state.queue.len(),
            in_flight_operations: state.in_flight_operations,
            submitted_operations: state.telemetry.submitted_operations,
            finished_operations: state.telemetry.finished_operations,
            cancelled_operations: state.telemetry.cancelled_operations,
            io_failures: state.telemetry.io_failures,
            dispatch_failures: state.telemetry.dispatch_failures,
            total_bytes_read: state.telemetry.total_bytes_read,
            total_bytes_written: state.telemetry.total_bytes_written,
            total_resolved_addresses: state.telemetry.total_resolved_addresses,
            readiness_waits: state.telemetry.readiness_waits,
            max_queue_depth: state.telemetry.max_queue_depth,
            max_in_flight_operations: state.telemetry.max_in_flight_operations,
            last_queue_wait: state.telemetry.last_queue_wait,
            max_queue_wait: state.telemetry.max_queue_wait,
            last_execution_time: state.telemetry.last_execution_time,
            max_execution_time: state.telemetry.max_execution_time,
        }
    }
}

#[derive(Default)]
struct HostNetRuntimeState {
    shutting_down: bool,
    next_request_id: u64,
    queue: VecDeque<Box<dyn HostNetJob>>,
    in_flight_operations: usize,
    telemetry: HostNetRuntimeTelemetryState,
}

trait HostNetJob: Send {
    fn request_id(&self) -> u64;
    fn cancel_queued(self: Box<Self>, shared: &HostNetRuntimeShared, reason: Option<String>);
    fn run(self: Box<Self>, shared: &HostNetRuntimeShared, worker_name: &str);
}

struct HostNetOutcome<T> {
    value: T,
    bytes_transferred: Option<u64>,
    resolved_addresses: Option<u64>,
    readiness_waits: u64,
}

impl<T> HostNetOutcome<T> {
    fn without_bytes(value: T) -> Self {
        Self {
            value,
            bytes_transferred: None,
            resolved_addresses: None,
            readiness_waits: 0,
        }
    }
}

struct HostNetJobImpl<T, F>
where
    T: Send + 'static,
    F: FnOnce(
            Option<Arc<Mutex<Option<HostNetOrderedStreamReservation>>>>,
        ) -> io::Result<HostNetOutcome<T>>
        + Send
        + 'static,
{
    request_id: u64,
    operation: HostNetOperationKind,
    submitted_at: Instant,
    telemetry: Arc<Mutex<HostNetTaskTelemetryState>>,
    completion: HostAsyncCompletion,
    control: Arc<HostNetTaskControl<T>>,
    owner_async_context: AsyncContextRuntime,
    ordered_stream_reservation: Option<Arc<Mutex<Option<HostNetOrderedStreamReservation>>>>,
    execute: F,
}

impl<T, F> HostNetJob for HostNetJobImpl<T, F>
where
    T: Send + 'static,
    F: FnOnce(
            Option<Arc<Mutex<Option<HostNetOrderedStreamReservation>>>>,
        ) -> io::Result<HostNetOutcome<T>>
        + Send
        + 'static,
{
    fn request_id(&self) -> u64 {
        self.request_id
    }

    fn cancel_queued(self: Box<Self>, shared: &HostNetRuntimeShared, reason: Option<String>) {
        let job = *self;
        let queue_wait = job.submitted_at.elapsed();
        job.control.finish_cancelled(queue_wait, reason);
        shared.finish_cancelled_job(queue_wait);
    }

    fn run(self: Box<Self>, shared: &HostNetRuntimeShared, worker_name: &str) {
        let job = *self;
        let queue_wait = job.submitted_at.elapsed();
        {
            let mut telemetry = job
                .telemetry
                .lock()
                .expect("host network task telemetry mutex poisoned");
            telemetry.state = HostNetTaskState::Running;
            telemetry.worker_name = Some(worker_name.to_string());
            telemetry.queue_wait = Some(queue_wait);
        }

        let execute_started_at = Instant::now();
        let result = (job.execute)(job.ordered_stream_reservation.clone());
        let execution_time = execute_started_at.elapsed();
        let bytes_transferred = result
            .as_ref()
            .ok()
            .and_then(|outcome| outcome.bytes_transferred);
        let resolved_addresses = result
            .as_ref()
            .ok()
            .and_then(|outcome| outcome.resolved_addresses);
        let readiness_waits = result.as_ref().map_or(0, |outcome| outcome.readiness_waits);
        let io_failed = result.is_err();
        let initial_error = result.as_ref().err().map(|error| error.to_string());
        {
            let mut telemetry = job
                .telemetry
                .lock()
                .expect("host network task telemetry mutex poisoned");
            telemetry.execution_time = Some(execution_time);
            telemetry.bytes_transferred = bytes_transferred;
            telemetry.resolved_addresses = resolved_addresses;
            telemetry.readiness_waits = readiness_waits;
            telemetry.last_error = initial_error.clone();
            telemetry.state = HostNetTaskState::CallbackQueued;
        }

        let telemetry = job.telemetry.clone();
        let callback_async_context = job.owner_async_context.clone();
        let control = job.control.clone();
        let completion_result = result
            .map(|outcome| outcome.value)
            .map_err(HostNetError::Io);
        let dispatch_outcome = job.completion.dispatch(move || {
            {
                let mut telemetry = telemetry
                    .lock()
                    .expect("host network task telemetry mutex poisoned");
                telemetry.state = HostNetTaskState::Completed;
                if let Some(snapshot) = callback_async_context.current_snapshot() {
                    telemetry.callback_async_id = Some(snapshot.async_id());
                    telemetry.callback_trigger_async_id = Some(snapshot.trigger_async_id());
                    telemetry.callback_home_domain = Some(snapshot.home_domain());
                }
            }
            control.send_result(completion_result);
            Ok::<_, VThreadError>(())
        });

        let dispatch_failed = match dispatch_outcome {
            Ok(_) => false,
            Err(error) => {
                let error_text = error.to_string();
                {
                    let mut telemetry = job
                        .telemetry
                        .lock()
                        .expect("host network task telemetry mutex poisoned");
                    telemetry.state = HostNetTaskState::DispatchFailed;
                    telemetry.last_error = Some(error_text);
                }
                job.control.send_result(Err(HostNetError::Dispatch(error)));
                true
            }
        };

        shared.finish_job(
            job.operation,
            queue_wait,
            execution_time,
            bytes_transferred,
            resolved_addresses,
            readiness_waits,
            io_failed,
            dispatch_failed,
        );
    }
}

fn host_net_worker(shared: Arc<HostNetRuntimeShared>, worker_name: String) {
    while let Some(job) = shared.next_job() {
        job.run(&shared, &worker_name);
    }
}

fn default_worker_count() -> usize {
    std::thread::available_parallelism()
        .map(|parallelism| parallelism.get().min(4))
        .unwrap_or(4)
        .max(1)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::runtime::host_async::HostAsyncCompletionStateSnapshot;
    use crate::runtime::vthread::VThread;
    use std::net::{TcpListener, TcpStream};
    use std::thread;
    use std::time::Duration;
    #[cfg(unix)]
    use std::{mem, os::fd::AsRawFd};
    #[cfg(windows)]
    use std::{mem, os::windows::io::AsRawSocket};

    fn connected_stream_handle(handle_id: u64) -> (HostTcpStreamHandle, TcpStream) {
        let listener = TcpListener::bind("127.0.0.1:0").expect("loopback listener should bind");
        let addr = listener
            .local_addr()
            .expect("loopback listener should report its local address");
        let accept_thread = thread::spawn(move || {
            listener
                .accept()
                .expect("loopback listener should accept one peer")
                .0
        });
        let stream = TcpStream::connect(addr).expect("loopback client should connect");
        let local_addr = stream
            .local_addr()
            .expect("loopback client should report its local address");
        let peer_addr = stream
            .peer_addr()
            .expect("loopback client should report its peer address");
        configure_connected_stream_for_steady_state(&stream)
            .expect("connected loopback stream should enable steady-state mode");
        let peer = accept_thread
            .join()
            .expect("loopback accept thread should finish cleanly");
        (
            HostTcpStreamHandle::new(
                handle_id,
                format!("{local_addr} -> {peer_addr}"),
                local_addr,
                peer_addr,
                stream,
            ),
            peer,
        )
    }

    #[cfg(unix)]
    fn set_socket_buffer(stream: &TcpStream, option: libc::c_int, bytes: libc::c_int) {
        let result = unsafe {
            libc::setsockopt(
                stream.as_raw_fd(),
                libc::SOL_SOCKET,
                option,
                (&bytes as *const libc::c_int).cast(),
                mem::size_of::<libc::c_int>() as libc::socklen_t,
            )
        };
        assert_eq!(
            result, 0,
            "socket buffer option {option} should be configurable"
        );
    }

    #[cfg(windows)]
    fn set_socket_buffer(stream: &TcpStream, option: i32, bytes: i32) {
        let result = unsafe {
            setsockopt(
                stream.as_raw_socket(),
                WINDOWS_SOL_SOCKET,
                option,
                (&bytes as *const i32).cast::<i8>(),
                mem::size_of::<i32>() as i32,
            )
        };
        assert_eq!(
            result,
            0,
            "socket buffer option {option} should be configurable: {:?}",
            io::Error::from_raw_os_error(unsafe { WSAGetLastError() })
        );
    }

    #[cfg(any(unix, windows))]
    fn set_send_socket_buffer(stream: &TcpStream, bytes: i32) {
        #[cfg(unix)]
        set_socket_buffer(stream, libc::SO_SNDBUF, bytes as libc::c_int);
        #[cfg(windows)]
        set_socket_buffer(stream, WINDOWS_SO_SNDBUF, bytes);
    }

    #[cfg(any(unix, windows))]
    fn set_recv_socket_buffer(stream: &TcpStream, bytes: i32) {
        #[cfg(unix)]
        set_socket_buffer(stream, libc::SO_RCVBUF, bytes as libc::c_int);
        #[cfg(windows)]
        set_socket_buffer(stream, WINDOWS_SO_RCVBUF, bytes);
    }

    #[test]
    fn ordered_stream_operations_preserve_sequence_and_skip_cancelled_slots() {
        let (stream, _peer) = connected_stream_handle(900);
        stream
            .set_write_backpressure_limits(5, 4)
            .expect("small backpressure thresholds should be accepted");

        let first = stream.reserve_ordered_operation(4);
        let second = stream.reserve_ordered_operation(4);
        let third = stream.reserve_ordered_operation(4);
        let queued = stream.backpressure_snapshot();
        assert_eq!(queued.pending_write_bytes, 12);
        assert_eq!(queued.pending_write_operations, 3);
        assert!(queued.is_backpressured);

        stream.cancel_ordered_operation(second);
        let after_cancel = stream.backpressure_snapshot();
        assert_eq!(after_cancel.pending_write_bytes, 8);
        assert_eq!(after_cancel.pending_write_operations, 2);
        assert!(after_cancel.is_backpressured);

        let observed = Arc::new(Mutex::new(Vec::new()));
        let (first_started_tx, first_started_rx) = mpsc::channel();
        let (release_first_tx, release_first_rx) = mpsc::channel();

        let first_stream = stream.clone();
        let first_observed = observed.clone();
        let first_thread = thread::spawn(move || {
            first_stream
                .run_ordered_operation(first, |_| {
                    first_observed
                        .lock()
                        .expect("ordered-operation observation mutex should not be poisoned")
                        .push(1);
                    first_started_tx
                        .send(())
                        .expect("first ordered operation should signal startup");
                    release_first_rx
                        .recv()
                        .expect("first ordered operation should wait for release");
                    Ok(HostNetOutcome::without_bytes(()))
                })
                .expect("first ordered operation should succeed");
        });

        first_started_rx
            .recv_timeout(Duration::from_secs(1))
            .expect("first ordered operation should start");

        let third_stream = stream.clone();
        let third_observed = observed.clone();
        let third_thread = thread::spawn(move || {
            third_stream
                .run_ordered_operation(third, |_| {
                    third_observed
                        .lock()
                        .expect("ordered-operation observation mutex should not be poisoned")
                        .push(3);
                    Ok(HostNetOutcome::without_bytes(()))
                })
                .expect("third ordered operation should succeed");
        });

        thread::sleep(Duration::from_millis(20));
        assert_eq!(
            *observed
                .lock()
                .expect("ordered-operation observation mutex should not be poisoned"),
            vec![1]
        );

        release_first_tx
            .send(())
            .expect("first ordered operation should be released");
        first_thread
            .join()
            .expect("first ordered-operation thread should finish");
        third_thread
            .join()
            .expect("third ordered-operation thread should finish");

        assert_eq!(
            *observed
                .lock()
                .expect("ordered-operation observation mutex should not be poisoned"),
            vec![1, 3]
        );
        let drained = stream.backpressure_snapshot();
        assert_eq!(drained.pending_write_bytes, 0);
        assert_eq!(drained.pending_write_operations, 0);
        assert!(!drained.is_backpressured);
        assert_eq!(drained.drain_notifications, 1);
    }

    #[test]
    fn wait_for_backpressure_relief_observes_hysteresis_release() {
        let (stream, _peer) = connected_stream_handle(901);
        stream
            .set_write_backpressure_limits(4, 2)
            .expect("small backpressure thresholds should be accepted");

        let reservation = stream.reserve_ordered_operation(5);
        assert!(!stream.wait_for_backpressure_relief(Some(Duration::from_millis(5))));
        let worker_stream = stream.clone();
        let worker = thread::spawn(move || {
            worker_stream
                .run_ordered_operation(reservation, |_| {
                    thread::sleep(Duration::from_millis(40));
                    Ok(HostNetOutcome::without_bytes(()))
                })
                .expect("ordered write reservation should complete");
        });

        assert!(stream.wait_for_backpressure_relief(Some(Duration::from_secs(1))));
        worker
            .join()
            .expect("ordered-operation worker thread should finish");
        let drained = stream.backpressure_snapshot();
        assert_eq!(drained.pending_write_bytes, 0);
        assert_eq!(drained.pending_write_operations, 0);
        assert!(!drained.is_backpressured);
        assert_eq!(drained.drain_notifications, 1);
    }

    #[cfg(any(unix, windows))]
    #[test]
    fn steady_state_write_records_readiness_waits_before_peer_drains() {
        let owner = VThread::new();
        let (stream, mut peer) = connected_stream_handle(902);
        peer.set_read_timeout(Some(Duration::from_secs(1)))
            .expect("peer read timeout should be configurable");
        stream
            .with_stream(HostNetOperationKind::WriteTcp, |stream| {
                set_send_socket_buffer(stream, 4 * 1024);
                Ok(HostNetOutcome::without_bytes(()))
            })
            .expect("steady-state client stream should expose its underlying socket");
        set_recv_socket_buffer(&peer, 4 * 1024);

        let payload = vec![0x5au8; 512 * 1024];
        let expected_len = payload.len();
        let reservation = stream.reserve_ordered_operation(expected_len);
        let owner_for_write = owner.clone();
        let stream_for_write = stream.clone();
        let writer = thread::spawn(move || {
            stream_for_write
                .run_ordered_operation(reservation, move |state| {
                    let socket = state
                        .stream
                        .as_mut()
                        .expect("steady-state write should still own an open stream");
                    write_connected_stream(&owner_for_write, socket, &payload)
                })
                .expect("steady-state ordered write should complete")
        });
        let reader = thread::spawn(move || {
            thread::sleep(Duration::from_millis(50));
            let mut total = 0usize;
            let mut buffer = vec![0u8; 16 * 1024];
            while total < expected_len {
                let read_len = peer
                    .read(&mut buffer)
                    .expect("peer should eventually drain the queued steady-state write");
                if read_len == 0 {
                    break;
                }
                total += read_len;
            }
            total
        });

        let outcome = writer
            .join()
            .expect("steady-state write worker should finish cleanly");
        assert_eq!(outcome.value, expected_len);
        assert_eq!(outcome.bytes_transferred, Some(expected_len as u64));
        assert!(
            outcome.readiness_waits > 0,
            "large steady-state writes should report at least one socket wait before the peer drains"
        );
        assert_eq!(
            reader
                .join()
                .expect("steady-state peer reader should finish cleanly"),
            expected_len
        );
    }

    #[cfg(windows)]
    #[test]
    fn steady_state_read_records_iocp_waits_before_peer_writes() {
        let owner = VThread::new();
        let (stream, mut peer) = connected_stream_handle(903);
        let owner_for_read = owner.clone();
        let stream_for_read = stream.clone();
        let reader = thread::spawn(move || {
            stream_for_read
                .with_stream(HostNetOperationKind::ReadTcp, |socket| {
                    read_connected_stream(&owner_for_read, socket, 4)
                })
                .expect("steady-state IOCP read should complete")
        });

        thread::sleep(Duration::from_millis(50));
        peer.write_all(b"ping")
            .expect("peer should publish bytes after the read starts waiting");

        let outcome = reader
            .join()
            .expect("steady-state IOCP read worker should finish cleanly");
        assert_eq!(outcome.value, b"ping");
        assert_eq!(outcome.bytes_transferred, Some(4));
        assert!(
            outcome.readiness_waits > 0,
            "late Windows IOCP reads should report at least one wait"
        );
    }

    #[test]
    fn host_net_task_join_timeout_times_out_without_consuming_a_late_result() {
        let owner = VThread::new();
        let completion = HostAsyncCompletion::host_io(&owner, "host_net.test.join_timeout");
        let telemetry = Arc::new(Mutex::new(HostNetTaskTelemetryState::new(
            1,
            HostNetOperationKind::DnsLookup,
            "localhost:80".to_string(),
        )));
        let (result_tx, result_rx) = mpsc::channel();
        let control = Arc::new(HostNetTaskControl {
            request_id: 1,
            completion: completion.clone(),
            telemetry: telemetry.clone(),
            shared: std::sync::Weak::new(),
            ordered_stream_reservation: None,
            result_tx: Mutex::new(None),
        });
        let task = HostNetTask {
            operation: HostNetOperationKind::DnsLookup,
            target: "localhost:80".to_string(),
            completion,
            telemetry,
            control,
            result_rx,
        };

        let sender = thread::spawn(move || {
            thread::sleep(Duration::from_millis(40));
            let _ = result_tx.send(Ok(HostDnsLookup {
                query: "localhost:80".to_string(),
                addresses: vec!["127.0.0.1:80".parse().expect("valid loopback address")],
            }));
        });

        assert!(matches!(
            task.join_timeout(Duration::from_millis(5)),
            Err(HostNetJoinError::Timeout)
        ));
        assert_eq!(
            task.join_timeout(Duration::from_secs(1))
                .expect("late host-network result should still be readable")
                .addresses,
            vec!["127.0.0.1:80".parse().expect("valid loopback address")]
        );
        sender
            .join()
            .expect("result producer thread should finish cleanly");
    }

    #[test]
    fn queued_host_net_task_can_be_cancelled_before_any_worker_executes_it() {
        let owner = VThread::new();
        let runtime = HostNetRuntime::with_worker_count(1)
            .expect("host network runtime should create one worker");
        let (blocker_started_tx, blocker_started_rx) = mpsc::channel();
        let (blocker_release_tx, blocker_release_rx) = mpsc::channel();
        let (cancelled_executed_tx, cancelled_executed_rx) = mpsc::channel();

        let blocker = runtime
            .submit(
                &owner,
                HostNetOperationKind::DnsLookup,
                "blocker.local:80".to_string(),
                None,
                move |_| {
                    blocker_started_tx
                        .send(())
                        .expect("blocking job should signal startup");
                    blocker_release_rx
                        .recv()
                        .expect("blocking job should wait for release");
                    Ok(HostNetOutcome {
                        value: HostDnsLookup {
                            query: "blocker.local:80".to_string(),
                            addresses: vec![
                                "127.0.0.1:80".parse().expect("valid loopback address"),
                            ],
                        },
                        bytes_transferred: None,
                        resolved_addresses: Some(1),
                        readiness_waits: 0,
                    })
                },
            )
            .expect("blocking job should submit");
        blocker_started_rx
            .recv_timeout(Duration::from_secs(1))
            .expect("blocking job should start");

        let cancelled = runtime
            .submit(
                &owner,
                HostNetOperationKind::DnsLookup,
                "cancelled.local:80".to_string(),
                None,
                move |_| {
                    cancelled_executed_tx
                        .send(())
                        .expect("cancelled job should not run");
                    Ok(HostNetOutcome {
                        value: HostDnsLookup {
                            query: "cancelled.local:80".to_string(),
                            addresses: vec![
                                "127.0.0.1:80".parse().expect("valid loopback address"),
                            ],
                        },
                        bytes_transferred: None,
                        resolved_addresses: Some(1),
                        readiness_waits: 0,
                    })
                },
            )
            .expect("cancelled job should submit");

        for _ in 0..100 {
            if runtime.telemetry_snapshot().queued_operations == 1 {
                break;
            }
            thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(runtime.telemetry_snapshot().queued_operations, 1);

        assert!(cancelled.cancel_pending(Some("cancelled while queued".to_string())));
        assert!(!cancelled.cancel_pending(Some("second cancellation".to_string())));
        assert!(matches!(
            cancelled.join(),
            Err(HostNetError::Cancelled {
                reason: Some(reason),
            }) if reason == "cancelled while queued"
        ));
        assert_eq!(
            cancelled.completion().telemetry_snapshot().state,
            HostAsyncCompletionStateSnapshot::Closed {
                reason: Some("cancelled while queued".to_string()),
            }
        );
        let telemetry = cancelled.telemetry_snapshot();
        assert_eq!(telemetry.state, HostNetTaskState::Cancelled);
        assert_eq!(telemetry.worker_name, None);
        assert!(telemetry.queue_wait.is_some());
        assert_eq!(telemetry.execution_time, None);
        assert_eq!(
            telemetry.last_error,
            Some("host network task cancelled: cancelled while queued".to_string())
        );

        blocker_release_tx
            .send(())
            .expect("blocking job should be released");
        assert_eq!(
            blocker
                .join()
                .expect("blocking job should succeed")
                .addresses,
            vec!["127.0.0.1:80".parse().expect("valid loopback address")]
        );
        assert!(matches!(
            cancelled_executed_rx.recv_timeout(Duration::from_millis(50)),
            Err(mpsc::RecvTimeoutError::Timeout | mpsc::RecvTimeoutError::Disconnected)
        ));

        let runtime_telemetry = runtime.telemetry_snapshot();
        assert_eq!(runtime_telemetry.submitted_operations, 2);
        assert_eq!(runtime_telemetry.finished_operations, 2);
        assert_eq!(runtime_telemetry.cancelled_operations, 1);
        assert_eq!(runtime_telemetry.io_failures, 0);
        assert_eq!(runtime_telemetry.dispatch_failures, 0);
        assert_eq!(runtime_telemetry.total_resolved_addresses, 1);
        assert_eq!(runtime_telemetry.queued_operations, 0);
    }

    #[test]
    fn host_net_http_request_round_trips_local_server() {
        let owner = VThread::new();
        let runtime = HostNetRuntime::with_worker_count(1)
            .expect("host network runtime should create one worker");
        let listener = TcpListener::bind("127.0.0.1:0")
            .expect("loopback HTTP listener should bind");
        let addr = listener
            .local_addr()
            .expect("loopback HTTP listener should report its address");
        let server = thread::spawn(move || {
            let (mut stream, _) = listener
                .accept()
                .expect("loopback HTTP listener should accept one client");
            let mut request = [0u8; 2048];
            let read_len = stream
                .read(&mut request)
                .expect("loopback HTTP server should read the request");
            let request_text = String::from_utf8_lossy(&request[..read_len]);
            assert!(
                request_text.starts_with("GET /hello?name=ts4 HTTP/1.1\r\n"),
                "expected an HTTP GET request line, got {:?}",
                request_text.lines().next()
            );
            write!(
                stream,
                "HTTP/1.1 200 OK\r\nContent-Length: 11\r\nX-Test: ok\r\n\r\nhello world"
            )
            .expect("loopback HTTP server should write its response");
        });

        let request = HostHttpRequest::get(format!("http://{addr}/hello?name=ts4"))
            .expect("host HTTP request should validate loopback URL")
            .with_connect_timeout(Duration::from_secs(2))
            .with_io_timeout(Duration::from_secs(2));
        let task = runtime
            .http_request(&owner, request)
            .expect("host HTTP request should submit");
        let response = task.join().expect("host HTTP request should succeed");
        server
            .join()
            .expect("loopback HTTP server should finish cleanly");

        assert_eq!(response.status_code, 200);
        assert_eq!(response.status_text, "OK");
        assert_eq!(response.body, b"hello world".to_vec());
        assert!(response.url.ends_with("/hello?name=ts4"));
        assert!(response.headers.iter().any(|(name, value)| {
            name.eq_ignore_ascii_case("x-test") && value == "ok"
        }));

        let telemetry = task.telemetry_snapshot();
        assert_eq!(telemetry.operation, HostNetOperationKind::HttpRequest);
        assert_eq!(telemetry.state, HostNetTaskState::Completed);
        assert_eq!(
            telemetry.callback_home_domain,
            Some(AsyncContextDomain::VThread(owner.id()))
        );
        assert_eq!(task.completion_telemetry().successful_dispatches, 1);
    }
}

#[cfg(windows)]
#[link(name = "Ws2_32")]
unsafe extern "system" {
    fn WSARecv(
        socket: RawSocket,
        buffers: *mut WindowsWsabuf,
        buffer_count: u32,
        bytes_received: *mut u32,
        flags: *mut u32,
        overlapped: *mut WindowsOverlapped,
        completion_routine: WindowsOverlappedCompletionRoutine,
    ) -> i32;
    fn WSASend(
        socket: RawSocket,
        buffers: *mut WindowsWsabuf,
        buffer_count: u32,
        bytes_sent: *mut u32,
        flags: u32,
        overlapped: *mut WindowsOverlapped,
        completion_routine: WindowsOverlappedCompletionRoutine,
    ) -> i32;
    fn WSAGetLastError() -> i32;
    fn WSAGetOverlappedResult(
        socket: RawSocket,
        overlapped: *mut WindowsOverlapped,
        bytes_transferred: *mut u32,
        wait: i32,
        flags: *mut u32,
    ) -> i32;
}

#[cfg(all(windows, test))]
#[link(name = "Ws2_32")]
unsafe extern "system" {
    fn setsockopt(
        socket: RawSocket,
        level: i32,
        option_name: i32,
        option_value: *const i8,
        option_len: i32,
    ) -> i32;
}

#[cfg(windows)]
#[link(name = "kernel32")]
unsafe extern "system" {
    fn CancelIoEx(file: RawHandle, overlapped: *mut c_void) -> i32;
}
