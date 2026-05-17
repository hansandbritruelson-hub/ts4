use super::async_context::{AsyncContextDomain, AsyncContextRuntime};
use super::host_async::{
    HostAsyncCompletion, HostAsyncCompletionError, HostAsyncCompletionTelemetrySnapshot,
};
use super::vthread::{VThread, VThreadError};
use std::collections::{BTreeSet, VecDeque};
use std::ffi::OsString;
use std::fmt;
use std::fs::{self, OpenOptions};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, mpsc};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant, SystemTime};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HostFsOperationKind {
    OpenFile,
    ReadFile,
    WriteFile,
    ReadHandle,
    WriteHandle,
    FlushHandle,
    CloseHandle,
    Metadata,
    CreateDirAll,
    RemoveFile,
    Rename,
    ReadDir,
}

impl HostFsOperationKind {
    const fn detail(self) -> &'static str {
        match self {
            Self::OpenFile => "host_fs.open_file",
            Self::ReadFile => "host_fs.read_file",
            Self::WriteFile => "host_fs.write_file",
            Self::ReadHandle => "host_fs.read_handle",
            Self::WriteHandle => "host_fs.write_handle",
            Self::FlushHandle => "host_fs.flush_handle",
            Self::CloseHandle => "host_fs.close_handle",
            Self::Metadata => "host_fs.metadata",
            Self::CreateDirAll => "host_fs.create_dir_all",
            Self::RemoveFile => "host_fs.remove_file",
            Self::Rename => "host_fs.rename",
            Self::ReadDir => "host_fs.read_dir",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct HostFsOpenOptions {
    pub read: bool,
    pub write: bool,
    pub append: bool,
    pub truncate: bool,
    pub create: bool,
    pub create_new: bool,
}

impl HostFsOpenOptions {
    pub const fn new() -> Self {
        Self {
            read: false,
            write: false,
            append: false,
            truncate: false,
            create: false,
            create_new: false,
        }
    }

    pub const fn read_only() -> Self {
        Self {
            read: true,
            ..Self::new()
        }
    }

    pub const fn write_truncate_create() -> Self {
        Self {
            write: true,
            truncate: true,
            create: true,
            ..Self::new()
        }
    }

    pub fn with_read(mut self, read: bool) -> Self {
        self.read = read;
        self
    }

    pub fn with_write(mut self, write: bool) -> Self {
        self.write = write;
        self
    }

    pub fn with_append(mut self, append: bool) -> Self {
        self.append = append;
        self
    }

    pub fn with_truncate(mut self, truncate: bool) -> Self {
        self.truncate = truncate;
        self
    }

    pub fn with_create(mut self, create: bool) -> Self {
        self.create = create;
        self
    }

    pub fn with_create_new(mut self, create_new: bool) -> Self {
        self.create_new = create_new;
        self
    }

    fn validate(self) -> io::Result<()> {
        if !self.read && !self.write && !self.append {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "host filesystem open requires at least one of read/write/append",
            ));
        }
        if (self.create || self.create_new || self.truncate) && !self.write && !self.append {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "host filesystem create/truncate options require write or append access",
            ));
        }
        Ok(())
    }

    fn into_std(self) -> io::Result<OpenOptions> {
        self.validate()?;
        let mut options = OpenOptions::new();
        options.read(self.read);
        options.write(self.write);
        options.append(self.append);
        options.truncate(self.truncate);
        options.create(self.create);
        options.create_new(self.create_new);
        Ok(options)
    }
}

#[derive(Debug)]
pub enum HostFsRuntimeInitError {
    ZeroWorkers,
    Spawn(io::Error),
}

impl fmt::Display for HostFsRuntimeInitError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::ZeroWorkers => {
                formatter.write_str("host filesystem runtime requires at least one worker")
            }
            Self::Spawn(error) => {
                write!(formatter, "failed to spawn host filesystem worker: {error}")
            }
        }
    }
}

impl std::error::Error for HostFsRuntimeInitError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Spawn(error) => Some(error),
            Self::ZeroWorkers => None,
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum HostFsSubmitError {
    ShuttingDown,
}

impl fmt::Display for HostFsSubmitError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::ShuttingDown => formatter.write_str("host filesystem runtime is shutting down"),
        }
    }
}

impl std::error::Error for HostFsSubmitError {}

#[derive(Debug)]
pub enum HostFsError {
    Io(io::Error),
    Cancelled { reason: Option<String> },
    Dispatch(HostAsyncCompletionError),
    ResultChannelClosed,
}

impl HostFsError {
    pub fn io_kind(&self) -> Option<io::ErrorKind> {
        match self {
            Self::Io(error) => Some(error.kind()),
            Self::Cancelled { .. } | Self::Dispatch(_) | Self::ResultChannelClosed => None,
        }
    }
}

impl fmt::Display for HostFsError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(error) => write!(formatter, "{error}"),
            Self::Cancelled { reason } => match reason {
                Some(reason) => write!(formatter, "host filesystem task cancelled: {reason}"),
                None => formatter.write_str("host filesystem task cancelled"),
            },
            Self::Dispatch(error) => write!(formatter, "{error}"),
            Self::ResultChannelClosed => {
                formatter.write_str("host filesystem result channel closed before completion")
            }
        }
    }
}

impl std::error::Error for HostFsError {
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
pub enum HostFsJoinError {
    Timeout,
    Task(HostFsError),
}

impl fmt::Display for HostFsJoinError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Timeout => formatter.write_str("host filesystem task timed out"),
            Self::Task(error) => write!(formatter, "{error}"),
        }
    }
}

impl std::error::Error for HostFsJoinError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Timeout => None,
            Self::Task(error) => Some(error),
        }
    }
}

const DEFAULT_HANDLE_WRITE_HIGH_WATERMARK_BYTES: usize = 64 * 1024;
const DEFAULT_HANDLE_WRITE_LOW_WATERMARK_BYTES: usize = 32 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HostFsFileHandleBackpressureConfig {
    pub high_watermark_bytes: usize,
    pub low_watermark_bytes: usize,
}

impl Default for HostFsFileHandleBackpressureConfig {
    fn default() -> Self {
        Self {
            high_watermark_bytes: DEFAULT_HANDLE_WRITE_HIGH_WATERMARK_BYTES,
            low_watermark_bytes: DEFAULT_HANDLE_WRITE_LOW_WATERMARK_BYTES,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HostFsFileHandleBackpressureConfigError {
    ZeroHighWatermark,
    LowWatermarkExceedsHighWatermark {
        low_watermark_bytes: usize,
        high_watermark_bytes: usize,
    },
}

impl fmt::Display for HostFsFileHandleBackpressureConfigError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::ZeroHighWatermark => formatter
                .write_str("file-handle write backpressure requires a non-zero high watermark"),
            Self::LowWatermarkExceedsHighWatermark {
                low_watermark_bytes,
                high_watermark_bytes,
            } => write!(
                formatter,
                "file-handle write low watermark {low_watermark_bytes} cannot exceed high watermark {high_watermark_bytes}"
            ),
        }
    }
}

impl std::error::Error for HostFsFileHandleBackpressureConfigError {}

impl HostFsFileHandleBackpressureConfig {
    pub fn new(
        high_watermark_bytes: usize,
        low_watermark_bytes: usize,
    ) -> Result<Self, HostFsFileHandleBackpressureConfigError> {
        if high_watermark_bytes == 0 {
            return Err(HostFsFileHandleBackpressureConfigError::ZeroHighWatermark);
        }
        if low_watermark_bytes > high_watermark_bytes {
            return Err(
                HostFsFileHandleBackpressureConfigError::LowWatermarkExceedsHighWatermark {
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
pub struct HostFsFileHandleBackpressureSnapshot {
    pub pending_write_bytes: usize,
    pub pending_write_operations: usize,
    pub high_watermark_bytes: usize,
    pub low_watermark_bytes: usize,
    pub is_backpressured: bool,
    pub drain_notifications: u64,
}

fn closed_handle_error(handle_id: u64, path: &Path, operation: HostFsOperationKind) -> io::Error {
    io::Error::new(
        io::ErrorKind::BrokenPipe,
        format!(
            "host filesystem handle {handle_id} for {} is already closed during {}",
            path.display(),
            operation.detail()
        ),
    )
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HostFsMetadata {
    pub len: u64,
    pub is_file: bool,
    pub is_dir: bool,
    pub is_symlink: bool,
    pub readonly: bool,
    pub accessed: Option<SystemTime>,
    pub modified: Option<SystemTime>,
    pub created: Option<SystemTime>,
}

impl HostFsMetadata {
    fn from_std(metadata: fs::Metadata) -> Self {
        let file_type = metadata.file_type();
        Self {
            len: metadata.len(),
            is_file: file_type.is_file(),
            is_dir: file_type.is_dir(),
            is_symlink: file_type.is_symlink(),
            readonly: metadata.permissions().readonly(),
            accessed: metadata.accessed().ok(),
            modified: metadata.modified().ok(),
            created: metadata.created().ok(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HostFsDirEntry {
    pub path: PathBuf,
    pub file_name: OsString,
    pub is_file: bool,
    pub is_dir: bool,
    pub is_symlink: bool,
}

impl HostFsDirEntry {
    fn from_std(entry: fs::DirEntry) -> io::Result<Self> {
        let file_type = entry.file_type()?;
        Ok(Self {
            path: entry.path(),
            file_name: entry.file_name(),
            is_file: file_type.is_file(),
            is_dir: file_type.is_dir(),
            is_symlink: file_type.is_symlink(),
        })
    }
}

struct HostFsFileHandleState {
    file: Option<fs::File>,
    next_ordered_sequence: u64,
    ordered_turn: u64,
    skipped_sequences: BTreeSet<u64>,
    pending_write_bytes: usize,
    pending_write_operations: usize,
    backpressure: HostFsFileHandleBackpressureConfig,
    backpressured: bool,
    drain_notifications: u64,
}

struct HostFsFileHandleInner {
    handle_id: u64,
    path: PathBuf,
    state: Mutex<HostFsFileHandleState>,
    ordered_ops: Condvar,
}

#[derive(Clone)]
pub struct HostFsFileHandle {
    inner: Arc<HostFsFileHandleInner>,
}

impl fmt::Debug for HostFsFileHandle {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        let closed = self
            .inner
            .state
            .lock()
            .expect("host filesystem handle state mutex poisoned")
            .file
            .is_none();
        formatter
            .debug_struct("HostFsFileHandle")
            .field("handle_id", &self.id())
            .field("path", &self.path())
            .field("closed", &closed)
            .finish()
    }
}

impl HostFsFileHandle {
    fn new(handle_id: u64, path: PathBuf, file: fs::File) -> Self {
        Self {
            inner: Arc::new(HostFsFileHandleInner {
                handle_id,
                path,
                state: Mutex::new(HostFsFileHandleState {
                    file: Some(file),
                    next_ordered_sequence: 0,
                    ordered_turn: 0,
                    skipped_sequences: BTreeSet::new(),
                    pending_write_bytes: 0,
                    pending_write_operations: 0,
                    backpressure: HostFsFileHandleBackpressureConfig::default(),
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

    pub fn path(&self) -> &Path {
        &self.inner.path
    }

    pub fn is_closed(&self) -> bool {
        self.inner
            .state
            .lock()
            .expect("host filesystem handle state mutex poisoned")
            .file
            .is_none()
    }

    pub fn set_write_backpressure_limits(
        &self,
        high_watermark_bytes: usize,
        low_watermark_bytes: usize,
    ) -> Result<(), HostFsFileHandleBackpressureConfigError> {
        self.set_write_backpressure_config(HostFsFileHandleBackpressureConfig::new(
            high_watermark_bytes,
            low_watermark_bytes,
        )?);
        Ok(())
    }

    pub fn set_write_backpressure_config(&self, config: HostFsFileHandleBackpressureConfig) {
        let should_notify = {
            let mut state = self
                .inner
                .state
                .lock()
                .expect("host filesystem handle state mutex poisoned");
            state.backpressure = config;
            state.refresh_backpressure_after_config_change()
        };
        if should_notify {
            self.inner.ordered_ops.notify_all();
        }
    }

    pub fn backpressure_snapshot(&self) -> HostFsFileHandleBackpressureSnapshot {
        self.inner
            .state
            .lock()
            .expect("host filesystem handle state mutex poisoned")
            .backpressure_snapshot()
    }

    pub fn wait_for_backpressure_relief(&self, timeout: Option<Duration>) -> bool {
        let mut state = self
            .inner
            .state
            .lock()
            .expect("host filesystem handle state mutex poisoned");
        if !state.backpressured {
            return true;
        }
        let Some(timeout) = timeout else {
            while state.backpressured {
                state =
                    self.inner.ordered_ops.wait(state).expect(
                        "host filesystem handle state mutex poisoned while waiting for drain",
                    );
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
                .expect("host filesystem handle state mutex poisoned while waiting for drain");
            state = next_state;
            if wait_result.timed_out() && state.backpressured {
                return false;
            }
        }
        true
    }

    fn with_file<T>(
        &self,
        operation: HostFsOperationKind,
        action: impl FnOnce(&mut fs::File) -> io::Result<HostFsOutcome<T>>,
    ) -> io::Result<HostFsOutcome<T>> {
        let mut state = self
            .inner
            .state
            .lock()
            .expect("host filesystem handle state mutex poisoned");
        let Some(file) = state.file.as_mut() else {
            return Err(closed_handle_error(self.id(), &self.inner.path, operation));
        };
        action(file)
    }

    fn reserve_ordered_operation(
        &self,
        pending_write_bytes: usize,
    ) -> HostFsFileHandleOperationReservation {
        let mut state = self
            .inner
            .state
            .lock()
            .expect("host filesystem handle state mutex poisoned");
        state.reserve_ordered_operation(pending_write_bytes)
    }

    fn cancel_ordered_operation(&self, reservation: HostFsFileHandleOperationReservation) {
        {
            let mut state = self
                .inner
                .state
                .lock()
                .expect("host filesystem handle state mutex poisoned");
            state.cancel_ordered_operation(reservation);
        }
        self.inner.ordered_ops.notify_all();
    }

    fn run_ordered_operation<T>(
        &self,
        reservation: HostFsFileHandleOperationReservation,
        action: impl FnOnce(&mut HostFsFileHandleState) -> io::Result<HostFsOutcome<T>>,
    ) -> io::Result<HostFsOutcome<T>> {
        let result = {
            let mut state = self
                .inner
                .state
                .lock()
                .expect("host filesystem handle state mutex poisoned");
            while reservation.sequence != state.ordered_turn {
                state = self.inner.ordered_ops.wait(state).expect(
                    "host filesystem handle state mutex poisoned while waiting for ordered handle turn",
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

impl HostFsFileHandleState {
    fn reserve_ordered_operation(
        &mut self,
        pending_write_bytes: usize,
    ) -> HostFsFileHandleOperationReservation {
        let sequence = self.next_ordered_sequence;
        self.next_ordered_sequence = self
            .next_ordered_sequence
            .checked_add(1)
            .expect("host filesystem ordered-operation sequence overflowed");
        if pending_write_bytes != 0 {
            self.pending_write_bytes = self
                .pending_write_bytes
                .checked_add(pending_write_bytes)
                .expect("host filesystem pending-write bytes overflowed");
            self.pending_write_operations = self
                .pending_write_operations
                .checked_add(1)
                .expect("host filesystem pending-write operation counter overflowed");
            if self.pending_write_bytes > self.backpressure.high_watermark_bytes {
                self.backpressured = true;
            }
        }
        HostFsFileHandleOperationReservation {
            sequence,
            pending_write_bytes,
        }
    }

    fn cancel_ordered_operation(&mut self, reservation: HostFsFileHandleOperationReservation) {
        self.skipped_sequences.insert(reservation.sequence);
        self.release_backpressure_tracking(reservation.pending_write_bytes);
        self.advance_ordered_turn();
    }

    fn finish_ordered_operation(&mut self, reservation: HostFsFileHandleOperationReservation) {
        debug_assert_eq!(
            reservation.sequence, self.ordered_turn,
            "ordered file-handle operations must complete in sequence order"
        );
        self.ordered_turn = self
            .ordered_turn
            .checked_add(1)
            .expect("host filesystem ordered-turn counter overflowed");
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
            .expect("host filesystem pending-write bytes underflowed");
        self.pending_write_operations = self
            .pending_write_operations
            .checked_sub(1)
            .expect("host filesystem pending-write operation counter underflowed");
        if self.backpressured && self.pending_write_bytes <= self.backpressure.low_watermark_bytes {
            self.backpressured = false;
            self.drain_notifications = self
                .drain_notifications
                .checked_add(1)
                .expect("host filesystem drain-notification counter overflowed");
        }
    }

    fn advance_ordered_turn(&mut self) {
        while self.skipped_sequences.remove(&self.ordered_turn) {
            self.ordered_turn = self
                .ordered_turn
                .checked_add(1)
                .expect("host filesystem ordered-turn counter overflowed");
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
                .expect("host filesystem drain-notification counter overflowed");
            return true;
        }
        false
    }

    fn backpressure_snapshot(&self) -> HostFsFileHandleBackpressureSnapshot {
        HostFsFileHandleBackpressureSnapshot {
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
struct HostFsFileHandleOperationReservation {
    sequence: u64,
    pending_write_bytes: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HostFsTaskState {
    Queued,
    Running,
    CallbackQueued,
    Completed,
    Cancelled,
    DispatchFailed,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HostFsTaskTelemetrySnapshot {
    pub request_id: u64,
    pub operation: HostFsOperationKind,
    pub state: HostFsTaskState,
    pub worker_name: Option<String>,
    pub queue_wait: Option<Duration>,
    pub execution_time: Option<Duration>,
    pub bytes_transferred: Option<u64>,
    pub callback_async_id: Option<u64>,
    pub callback_trigger_async_id: Option<u64>,
    pub callback_home_domain: Option<AsyncContextDomain>,
    pub last_error: Option<String>,
}

struct HostFsTaskTelemetryState {
    request_id: u64,
    operation: HostFsOperationKind,
    state: HostFsTaskState,
    worker_name: Option<String>,
    queue_wait: Option<Duration>,
    execution_time: Option<Duration>,
    bytes_transferred: Option<u64>,
    callback_async_id: Option<u64>,
    callback_trigger_async_id: Option<u64>,
    callback_home_domain: Option<AsyncContextDomain>,
    last_error: Option<String>,
}

impl HostFsTaskTelemetryState {
    fn new(request_id: u64, operation: HostFsOperationKind) -> Self {
        Self {
            request_id,
            operation,
            state: HostFsTaskState::Queued,
            worker_name: None,
            queue_wait: None,
            execution_time: None,
            bytes_transferred: None,
            callback_async_id: None,
            callback_trigger_async_id: None,
            callback_home_domain: None,
            last_error: None,
        }
    }

    fn snapshot(&self) -> HostFsTaskTelemetrySnapshot {
        HostFsTaskTelemetrySnapshot {
            request_id: self.request_id,
            operation: self.operation,
            state: self.state,
            worker_name: self.worker_name.clone(),
            queue_wait: self.queue_wait,
            execution_time: self.execution_time,
            bytes_transferred: self.bytes_transferred,
            callback_async_id: self.callback_async_id,
            callback_trigger_async_id: self.callback_trigger_async_id,
            callback_home_domain: self.callback_home_domain,
            last_error: self.last_error.clone(),
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct HostFsRuntimeTelemetryState {
    submitted_operations: u64,
    finished_operations: u64,
    cancelled_operations: u64,
    io_failures: u64,
    dispatch_failures: u64,
    total_bytes_read: u64,
    total_bytes_written: u64,
    max_queue_depth: usize,
    max_in_flight_operations: usize,
    last_queue_wait: Option<Duration>,
    max_queue_wait: Option<Duration>,
    last_execution_time: Option<Duration>,
    max_execution_time: Option<Duration>,
}

impl HostFsRuntimeTelemetryState {
    fn record_submission(&mut self, queue_depth: usize) {
        self.submitted_operations = self
            .submitted_operations
            .checked_add(1)
            .expect("host filesystem submitted-operation counter overflowed");
        self.max_queue_depth = self.max_queue_depth.max(queue_depth);
    }

    fn record_started_operation(&mut self, in_flight_operations: usize) {
        self.max_in_flight_operations = self.max_in_flight_operations.max(in_flight_operations);
    }

    fn record_finished_operation(
        &mut self,
        kind: HostFsOperationKind,
        queue_wait: Duration,
        execution_time: Duration,
        bytes_transferred: Option<u64>,
        io_failed: bool,
    ) {
        self.finished_operations = self
            .finished_operations
            .checked_add(1)
            .expect("host filesystem finished-operation counter overflowed");
        if io_failed {
            self.io_failures = self
                .io_failures
                .checked_add(1)
                .expect("host filesystem I/O failure counter overflowed");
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
        match kind {
            HostFsOperationKind::OpenFile => {}
            HostFsOperationKind::ReadFile => {
                self.total_bytes_read = self
                    .total_bytes_read
                    .checked_add(bytes_transferred.unwrap_or(0))
                    .expect("host filesystem read-byte counter overflowed");
            }
            HostFsOperationKind::WriteFile => {
                self.total_bytes_written = self
                    .total_bytes_written
                    .checked_add(bytes_transferred.unwrap_or(0))
                    .expect("host filesystem write-byte counter overflowed");
            }
            HostFsOperationKind::ReadHandle => {
                self.total_bytes_read = self
                    .total_bytes_read
                    .checked_add(bytes_transferred.unwrap_or(0))
                    .expect("host filesystem read-byte counter overflowed");
            }
            HostFsOperationKind::WriteHandle => {
                self.total_bytes_written = self
                    .total_bytes_written
                    .checked_add(bytes_transferred.unwrap_or(0))
                    .expect("host filesystem write-byte counter overflowed");
            }
            HostFsOperationKind::FlushHandle
            | HostFsOperationKind::CloseHandle
            | HostFsOperationKind::Metadata
            | HostFsOperationKind::CreateDirAll
            | HostFsOperationKind::RemoveFile
            | HostFsOperationKind::Rename
            | HostFsOperationKind::ReadDir => {}
        }
    }

    fn record_dispatch_failure(&mut self) {
        self.dispatch_failures = self
            .dispatch_failures
            .checked_add(1)
            .expect("host filesystem dispatch-failure counter overflowed");
    }

    fn record_cancelled_operation(&mut self, queue_wait: Duration) {
        self.finished_operations = self
            .finished_operations
            .checked_add(1)
            .expect("host filesystem finished-operation counter overflowed");
        self.cancelled_operations = self
            .cancelled_operations
            .checked_add(1)
            .expect("host filesystem cancelled-operation counter overflowed");
        self.last_queue_wait = Some(queue_wait);
        self.max_queue_wait = Some(
            self.max_queue_wait
                .map(|current| current.max(queue_wait))
                .unwrap_or(queue_wait),
        );
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HostFsRuntimeTelemetrySnapshot {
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
    pub max_queue_depth: usize,
    pub max_in_flight_operations: usize,
    pub last_queue_wait: Option<Duration>,
    pub max_queue_wait: Option<Duration>,
    pub last_execution_time: Option<Duration>,
    pub max_execution_time: Option<Duration>,
}

pub struct HostFsTask<T> {
    operation: HostFsOperationKind,
    path: PathBuf,
    completion: HostAsyncCompletion,
    telemetry: Arc<Mutex<HostFsTaskTelemetryState>>,
    control: Arc<HostFsTaskControl<T>>,
    result_rx: mpsc::Receiver<Result<T, HostFsError>>,
}

#[derive(Clone)]
struct HostFsOrderedFileReservation {
    handle: HostFsFileHandle,
    reservation: HostFsFileHandleOperationReservation,
}

fn take_ordered_file_reservation(
    slot: &Option<Arc<Mutex<Option<HostFsOrderedFileReservation>>>>,
) -> Option<HostFsOrderedFileReservation> {
    slot.as_ref().and_then(|slot| {
        slot.lock()
            .expect("host filesystem ordered-file reservation mutex poisoned")
            .take()
    })
}

impl<T> HostFsTask<T> {
    pub fn operation(&self) -> HostFsOperationKind {
        self.operation
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn completion(&self) -> &HostAsyncCompletion {
        &self.completion
    }

    pub fn completion_telemetry(&self) -> HostAsyncCompletionTelemetrySnapshot {
        self.completion.telemetry_snapshot()
    }

    pub fn telemetry_snapshot(&self) -> HostFsTaskTelemetrySnapshot {
        self.telemetry
            .lock()
            .expect("host filesystem task telemetry mutex poisoned")
            .snapshot()
    }

    pub fn cancel_pending(&self, reason: Option<String>) -> bool
    where
        T: Send + 'static,
    {
        self.control.cancel_pending(reason)
    }

    pub fn join(&self) -> Result<T, HostFsError> {
        match self.result_rx.recv() {
            Ok(result) => result,
            Err(_) => Err(HostFsError::ResultChannelClosed),
        }
    }

    pub fn join_timeout(&self, timeout: Duration) -> Result<T, HostFsJoinError> {
        match self.result_rx.recv_timeout(timeout) {
            Ok(result) => result.map_err(HostFsJoinError::Task),
            Err(mpsc::RecvTimeoutError::Timeout) => Err(HostFsJoinError::Timeout),
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                Err(HostFsJoinError::Task(HostFsError::ResultChannelClosed))
            }
        }
    }
}

struct HostFsTaskControl<T> {
    request_id: u64,
    completion: HostAsyncCompletion,
    telemetry: Arc<Mutex<HostFsTaskTelemetryState>>,
    shared: std::sync::Weak<HostFsRuntimeShared>,
    ordered_file_reservation: Option<Arc<Mutex<Option<HostFsOrderedFileReservation>>>>,
    result_tx: Mutex<Option<mpsc::Sender<Result<T, HostFsError>>>>,
}

impl<T> HostFsTaskControl<T> {
    fn send_result(&self, result: Result<T, HostFsError>) {
        if let Some(result_tx) = self
            .result_tx
            .lock()
            .expect("host filesystem task result mutex poisoned")
            .take()
        {
            let _ = result_tx.send(result);
        }
    }

    fn finish_cancelled(&self, queue_wait: Duration, reason: Option<String>) {
        if let Some(ordered) = take_ordered_file_reservation(&self.ordered_file_reservation) {
            ordered.handle.cancel_ordered_operation(ordered.reservation);
        }
        let error = HostFsError::Cancelled {
            reason: reason.clone(),
        };
        {
            let mut telemetry = self
                .telemetry
                .lock()
                .expect("host filesystem task telemetry mutex poisoned");
            telemetry.state = HostFsTaskState::Cancelled;
            telemetry.queue_wait = Some(queue_wait);
            telemetry.execution_time = None;
            telemetry.bytes_transferred = None;
            telemetry.last_error = Some(error.to_string());
        }
        let _ = self.completion.close(reason);
        self.send_result(Err(error));
    }
}

impl<T> HostFsTaskControl<T>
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

pub struct HostFsRuntime {
    shared: Arc<HostFsRuntimeShared>,
    workers: Vec<JoinHandle<()>>,
}

impl HostFsRuntime {
    pub fn new() -> Result<Self, HostFsRuntimeInitError> {
        Self::with_worker_count(default_worker_count())
    }

    pub fn with_worker_count(worker_count: usize) -> Result<Self, HostFsRuntimeInitError> {
        if worker_count == 0 {
            return Err(HostFsRuntimeInitError::ZeroWorkers);
        }
        let shared = Arc::new(HostFsRuntimeShared::new(worker_count));
        let mut workers = Vec::with_capacity(worker_count);
        for worker_index in 0..worker_count {
            let worker_name = format!("ts4-host-fs-{worker_index}");
            let worker_shared = shared.clone();
            let spawn_result = thread::Builder::new()
                .name(worker_name.clone())
                .spawn(move || host_fs_worker(worker_shared, worker_name));
            match spawn_result {
                Ok(handle) => workers.push(handle),
                Err(error) => {
                    shared.begin_shutdown();
                    for worker in workers {
                        let _ = worker.join();
                    }
                    return Err(HostFsRuntimeInitError::Spawn(error));
                }
            }
        }
        Ok(Self { shared, workers })
    }

    pub fn telemetry_snapshot(&self) -> HostFsRuntimeTelemetrySnapshot {
        self.shared.telemetry_snapshot()
    }

    pub fn read_file(
        &self,
        owner: &VThread,
        path: impl Into<PathBuf>,
    ) -> Result<HostFsTask<Vec<u8>>, HostFsSubmitError> {
        let path = path.into();
        self.submit(
            owner,
            HostFsOperationKind::ReadFile,
            path.clone(),
            move || {
                let bytes = fs::read(&path)?;
                let byte_len = bytes.len() as u64;
                Ok(HostFsOutcome {
                    value: bytes,
                    bytes_transferred: Some(byte_len),
                })
            },
        )
    }

    pub fn open_file(
        &self,
        owner: &VThread,
        path: impl Into<PathBuf>,
        options: HostFsOpenOptions,
    ) -> Result<HostFsTask<HostFsFileHandle>, HostFsSubmitError> {
        let path = path.into();
        let handle_id = self.shared.allocate_handle_id();
        self.submit(
            owner,
            HostFsOperationKind::OpenFile,
            path.clone(),
            move || {
                let file = options.into_std()?.open(&path)?;
                Ok(HostFsOutcome {
                    value: HostFsFileHandle::new(handle_id, path.clone(), file),
                    bytes_transferred: None,
                })
            },
        )
    }

    pub fn write_file(
        &self,
        owner: &VThread,
        path: impl Into<PathBuf>,
        bytes: Vec<u8>,
    ) -> Result<HostFsTask<()>, HostFsSubmitError> {
        let path = path.into();
        self.submit(
            owner,
            HostFsOperationKind::WriteFile,
            path.clone(),
            move || {
                let byte_len = bytes.len() as u64;
                fs::write(&path, bytes)?;
                Ok(HostFsOutcome {
                    value: (),
                    bytes_transferred: Some(byte_len),
                })
            },
        )
    }

    pub fn read_handle(
        &self,
        owner: &VThread,
        handle: HostFsFileHandle,
        max_bytes: usize,
    ) -> Result<HostFsTask<Vec<u8>>, HostFsSubmitError> {
        let path = handle.path().to_path_buf();
        self.submit(owner, HostFsOperationKind::ReadHandle, path, move || {
            handle.with_file(HostFsOperationKind::ReadHandle, |file| {
                let mut bytes = vec![0u8; max_bytes];
                let read_len = file.read(&mut bytes)?;
                bytes.truncate(read_len);
                Ok(HostFsOutcome {
                    value: bytes,
                    bytes_transferred: Some(read_len as u64),
                })
            })
        })
    }

    pub fn write_handle(
        &self,
        owner: &VThread,
        handle: HostFsFileHandle,
        bytes: Vec<u8>,
    ) -> Result<HostFsTask<usize>, HostFsSubmitError> {
        let path = handle.path().to_path_buf();
        let byte_len = bytes.len();
        let ordered_file_reservation = HostFsOrderedFileReservation {
            handle: handle.clone(),
            reservation: handle.reserve_ordered_operation(byte_len),
        };
        self.submit_with_ordered(
            owner,
            HostFsOperationKind::WriteHandle,
            path,
            Some(ordered_file_reservation),
            move |ordered_slot| {
                let ordered = take_ordered_file_reservation(&ordered_slot).expect(
                    "ordered file-handle write reservation should exist while task executes",
                );
                let ordered_handle = ordered.handle.clone();
                ordered
                    .handle
                    .run_ordered_operation(ordered.reservation, move |state| {
                        let Some(file) = state.file.as_mut() else {
                            return Err(closed_handle_error(
                                ordered_handle.id(),
                                ordered_handle.path(),
                                HostFsOperationKind::WriteHandle,
                            ));
                        };
                        file.write_all(&bytes)?;
                        Ok(HostFsOutcome {
                            value: byte_len,
                            bytes_transferred: Some(byte_len as u64),
                        })
                    })
            },
        )
    }

    pub fn flush_handle(
        &self,
        owner: &VThread,
        handle: HostFsFileHandle,
    ) -> Result<HostFsTask<()>, HostFsSubmitError> {
        let path = handle.path().to_path_buf();
        let ordered_file_reservation = HostFsOrderedFileReservation {
            handle: handle.clone(),
            reservation: handle.reserve_ordered_operation(0),
        };
        self.submit_with_ordered(
            owner,
            HostFsOperationKind::FlushHandle,
            path,
            Some(ordered_file_reservation),
            move |ordered_slot| {
                let ordered = take_ordered_file_reservation(&ordered_slot).expect(
                    "ordered file-handle flush reservation should exist while task executes",
                );
                let ordered_handle = ordered.handle.clone();
                ordered
                    .handle
                    .run_ordered_operation(ordered.reservation, move |state| {
                        let Some(file) = state.file.as_mut() else {
                            return Err(closed_handle_error(
                                ordered_handle.id(),
                                ordered_handle.path(),
                                HostFsOperationKind::FlushHandle,
                            ));
                        };
                        file.flush()?;
                        Ok(HostFsOutcome {
                            value: (),
                            bytes_transferred: None,
                        })
                    })
            },
        )
    }

    pub fn close_handle(
        &self,
        owner: &VThread,
        handle: HostFsFileHandle,
    ) -> Result<HostFsTask<()>, HostFsSubmitError> {
        let path = handle.path().to_path_buf();
        let ordered_file_reservation = HostFsOrderedFileReservation {
            handle: handle.clone(),
            reservation: handle.reserve_ordered_operation(0),
        };
        self.submit_with_ordered(
            owner,
            HostFsOperationKind::CloseHandle,
            path,
            Some(ordered_file_reservation),
            move |ordered_slot| {
                let ordered = take_ordered_file_reservation(&ordered_slot).expect(
                    "ordered file-handle close reservation should exist while task executes",
                );
                let ordered_handle = ordered.handle.clone();
                ordered
                    .handle
                    .run_ordered_operation(ordered.reservation, move |state| {
                        let Some(file) = state.file.take() else {
                            return Err(closed_handle_error(
                                ordered_handle.id(),
                                ordered_handle.path(),
                                HostFsOperationKind::CloseHandle,
                            ));
                        };
                        drop(file);
                        Ok(HostFsOutcome {
                            value: (),
                            bytes_transferred: None,
                        })
                    })
            },
        )
    }

    pub fn metadata(
        &self,
        owner: &VThread,
        path: impl Into<PathBuf>,
    ) -> Result<HostFsTask<HostFsMetadata>, HostFsSubmitError> {
        let path = path.into();
        self.submit(
            owner,
            HostFsOperationKind::Metadata,
            path.clone(),
            move || {
                let metadata = fs::metadata(&path)?;
                Ok(HostFsOutcome {
                    value: HostFsMetadata::from_std(metadata),
                    bytes_transferred: None,
                })
            },
        )
    }

    pub fn create_dir_all(
        &self,
        owner: &VThread,
        path: impl Into<PathBuf>,
    ) -> Result<HostFsTask<()>, HostFsSubmitError> {
        let path = path.into();
        self.submit(
            owner,
            HostFsOperationKind::CreateDirAll,
            path.clone(),
            move || {
                fs::create_dir_all(&path)?;
                Ok(HostFsOutcome {
                    value: (),
                    bytes_transferred: None,
                })
            },
        )
    }

    pub fn remove_file(
        &self,
        owner: &VThread,
        path: impl Into<PathBuf>,
    ) -> Result<HostFsTask<()>, HostFsSubmitError> {
        let path = path.into();
        self.submit(
            owner,
            HostFsOperationKind::RemoveFile,
            path.clone(),
            move || {
                fs::remove_file(&path)?;
                Ok(HostFsOutcome {
                    value: (),
                    bytes_transferred: None,
                })
            },
        )
    }

    pub fn rename(
        &self,
        owner: &VThread,
        from: impl Into<PathBuf>,
        to: impl Into<PathBuf>,
    ) -> Result<HostFsTask<()>, HostFsSubmitError> {
        let from = from.into();
        let to = to.into();
        self.submit(
            owner,
            HostFsOperationKind::Rename,
            from.clone(),
            move || {
                fs::rename(&from, &to)?;
                Ok(HostFsOutcome {
                    value: (),
                    bytes_transferred: None,
                })
            },
        )
    }

    pub fn read_dir(
        &self,
        owner: &VThread,
        path: impl Into<PathBuf>,
    ) -> Result<HostFsTask<Vec<HostFsDirEntry>>, HostFsSubmitError> {
        let path = path.into();
        self.submit(
            owner,
            HostFsOperationKind::ReadDir,
            path.clone(),
            move || {
                let mut entries = fs::read_dir(&path)?
                    .map(|entry| entry.and_then(HostFsDirEntry::from_std))
                    .collect::<io::Result<Vec<_>>>()?;
                entries.sort_by(|lhs, rhs| lhs.file_name.cmp(&rhs.file_name));
                Ok(HostFsOutcome {
                    value: entries,
                    bytes_transferred: None,
                })
            },
        )
    }

    fn submit<T, F>(
        &self,
        owner: &VThread,
        operation: HostFsOperationKind,
        path: PathBuf,
        execute: F,
    ) -> Result<HostFsTask<T>, HostFsSubmitError>
    where
        T: Send + 'static,
        F: FnOnce() -> io::Result<HostFsOutcome<T>> + Send + 'static,
    {
        self.submit_with_ordered(owner, operation, path, None, move |_| execute())
    }

    fn submit_with_ordered<T, F>(
        &self,
        owner: &VThread,
        operation: HostFsOperationKind,
        path: PathBuf,
        ordered_file_reservation: Option<HostFsOrderedFileReservation>,
        execute: F,
    ) -> Result<HostFsTask<T>, HostFsSubmitError>
    where
        T: Send + 'static,
        F: FnOnce(
                Option<Arc<Mutex<Option<HostFsOrderedFileReservation>>>>,
            ) -> io::Result<HostFsOutcome<T>>
            + Send
            + 'static,
    {
        let completion = HostAsyncCompletion::host_io(owner, operation.detail());
        let (result_tx, result_rx) = mpsc::channel();
        let request_id = self.shared.next_request_id()?;
        let telemetry = Arc::new(Mutex::new(HostFsTaskTelemetryState::new(
            request_id, operation,
        )));
        let ordered_file_reservation =
            ordered_file_reservation.map(|reservation| Arc::new(Mutex::new(Some(reservation))));
        let control = Arc::new(HostFsTaskControl {
            request_id,
            completion: completion.clone(),
            telemetry: telemetry.clone(),
            shared: Arc::downgrade(&self.shared),
            ordered_file_reservation: ordered_file_reservation.clone(),
            result_tx: Mutex::new(Some(result_tx)),
        });
        let job = Box::new(HostFsJobImpl {
            request_id,
            operation,
            submitted_at: Instant::now(),
            telemetry: telemetry.clone(),
            completion: completion.clone(),
            control: control.clone(),
            owner_async_context: owner.async_context(),
            ordered_file_reservation,
            execute,
        }) as Box<dyn HostFsJob>;
        self.shared.enqueue(job)?;
        Ok(HostFsTask {
            operation,
            path,
            completion,
            telemetry,
            control,
            result_rx,
        })
    }
}

impl Drop for HostFsRuntime {
    fn drop(&mut self) {
        self.shared.begin_shutdown();
        for worker in self.workers.drain(..) {
            let _ = worker.join();
        }
    }
}

struct HostFsRuntimeShared {
    worker_count: usize,
    next_handle_id: AtomicU64,
    state: Mutex<HostFsRuntimeState>,
    condvar: Condvar,
}

impl HostFsRuntimeShared {
    fn new(worker_count: usize) -> Self {
        Self {
            worker_count,
            next_handle_id: AtomicU64::new(1),
            state: Mutex::new(HostFsRuntimeState::default()),
            condvar: Condvar::new(),
        }
    }

    fn allocate_handle_id(&self) -> u64 {
        self.next_handle_id.fetch_add(1, Ordering::Relaxed)
    }

    fn next_request_id(&self) -> Result<u64, HostFsSubmitError> {
        let mut state = self
            .state
            .lock()
            .expect("host filesystem runtime state mutex poisoned");
        if state.shutting_down {
            return Err(HostFsSubmitError::ShuttingDown);
        }
        let request_id = state.next_request_id;
        state.next_request_id = state
            .next_request_id
            .checked_add(1)
            .expect("host filesystem request-id counter overflowed");
        Ok(request_id)
    }

    fn enqueue(&self, job: Box<dyn HostFsJob>) -> Result<(), HostFsSubmitError> {
        let mut state = self
            .state
            .lock()
            .expect("host filesystem runtime state mutex poisoned");
        if state.shutting_down {
            return Err(HostFsSubmitError::ShuttingDown);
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
                .expect("host filesystem runtime state mutex poisoned");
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

    fn next_job(&self) -> Option<Box<dyn HostFsJob>> {
        let mut state = self
            .state
            .lock()
            .expect("host filesystem runtime state mutex poisoned");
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
                .expect("host filesystem runtime state mutex poisoned while waiting");
        }
    }

    fn finish_job(
        &self,
        operation: HostFsOperationKind,
        queue_wait: Duration,
        execution_time: Duration,
        bytes_transferred: Option<u64>,
        io_failed: bool,
        dispatch_failed: bool,
    ) {
        let mut state = self
            .state
            .lock()
            .expect("host filesystem runtime state mutex poisoned");
        state.in_flight_operations = state.in_flight_operations.saturating_sub(1);
        state.telemetry.record_finished_operation(
            operation,
            queue_wait,
            execution_time,
            bytes_transferred,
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
            .expect("host filesystem runtime state mutex poisoned");
        state.telemetry.record_cancelled_operation(queue_wait);
        if state.shutting_down && state.in_flight_operations == 0 && state.queue.is_empty() {
            self.condvar.notify_all();
        }
    }

    fn begin_shutdown(&self) {
        let mut state = self
            .state
            .lock()
            .expect("host filesystem runtime state mutex poisoned");
        state.shutting_down = true;
        self.condvar.notify_all();
    }

    fn telemetry_snapshot(&self) -> HostFsRuntimeTelemetrySnapshot {
        let state = self
            .state
            .lock()
            .expect("host filesystem runtime state mutex poisoned");
        HostFsRuntimeTelemetrySnapshot {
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
struct HostFsRuntimeState {
    shutting_down: bool,
    next_request_id: u64,
    queue: VecDeque<Box<dyn HostFsJob>>,
    in_flight_operations: usize,
    telemetry: HostFsRuntimeTelemetryState,
}

trait HostFsJob: Send {
    fn request_id(&self) -> u64;
    fn cancel_queued(self: Box<Self>, shared: &HostFsRuntimeShared, reason: Option<String>);
    fn run(self: Box<Self>, shared: &HostFsRuntimeShared, worker_name: &str);
}

struct HostFsOutcome<T> {
    value: T,
    bytes_transferred: Option<u64>,
}

#[cfg(test)]
impl<T> HostFsOutcome<T> {
    fn without_bytes(value: T) -> Self {
        Self {
            value,
            bytes_transferred: None,
        }
    }
}

struct HostFsJobImpl<T, F>
where
    T: Send + 'static,
    F: FnOnce(
            Option<Arc<Mutex<Option<HostFsOrderedFileReservation>>>>,
        ) -> io::Result<HostFsOutcome<T>>
        + Send
        + 'static,
{
    request_id: u64,
    operation: HostFsOperationKind,
    submitted_at: Instant,
    telemetry: Arc<Mutex<HostFsTaskTelemetryState>>,
    completion: HostAsyncCompletion,
    control: Arc<HostFsTaskControl<T>>,
    owner_async_context: AsyncContextRuntime,
    ordered_file_reservation: Option<Arc<Mutex<Option<HostFsOrderedFileReservation>>>>,
    execute: F,
}

impl<T, F> HostFsJob for HostFsJobImpl<T, F>
where
    T: Send + 'static,
    F: FnOnce(
            Option<Arc<Mutex<Option<HostFsOrderedFileReservation>>>>,
        ) -> io::Result<HostFsOutcome<T>>
        + Send
        + 'static,
{
    fn request_id(&self) -> u64 {
        self.request_id
    }

    fn cancel_queued(self: Box<Self>, shared: &HostFsRuntimeShared, reason: Option<String>) {
        let job = *self;
        let queue_wait = job.submitted_at.elapsed();
        job.control.finish_cancelled(queue_wait, reason);
        shared.finish_cancelled_job(queue_wait);
    }

    fn run(self: Box<Self>, shared: &HostFsRuntimeShared, worker_name: &str) {
        let job = *self;
        let queue_wait = job.submitted_at.elapsed();
        {
            let mut telemetry = job
                .telemetry
                .lock()
                .expect("host filesystem task telemetry mutex poisoned");
            telemetry.state = HostFsTaskState::Running;
            telemetry.worker_name = Some(worker_name.to_string());
            telemetry.queue_wait = Some(queue_wait);
        }

        let execute_started_at = Instant::now();
        let result = (job.execute)(job.ordered_file_reservation.clone());
        let execution_time = execute_started_at.elapsed();
        let bytes_transferred = result
            .as_ref()
            .ok()
            .and_then(|outcome| outcome.bytes_transferred);
        let io_failed = result.is_err();
        let initial_error = result.as_ref().err().map(|error| error.to_string());
        {
            let mut telemetry = job
                .telemetry
                .lock()
                .expect("host filesystem task telemetry mutex poisoned");
            telemetry.execution_time = Some(execution_time);
            telemetry.bytes_transferred = bytes_transferred;
            telemetry.last_error = initial_error.clone();
            telemetry.state = HostFsTaskState::CallbackQueued;
        }

        let telemetry = job.telemetry.clone();
        let callback_async_context = job.owner_async_context.clone();
        let control = job.control.clone();
        let completion_result = result.map(|outcome| outcome.value).map_err(HostFsError::Io);
        let dispatch_outcome = job.completion.dispatch(move || {
            {
                let mut telemetry = telemetry
                    .lock()
                    .expect("host filesystem task telemetry mutex poisoned");
                telemetry.state = HostFsTaskState::Completed;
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
                        .expect("host filesystem task telemetry mutex poisoned");
                    telemetry.state = HostFsTaskState::DispatchFailed;
                    telemetry.last_error = Some(error_text);
                }
                job.control.send_result(Err(HostFsError::Dispatch(error)));
                true
            }
        };

        shared.finish_job(
            job.operation,
            queue_wait,
            execution_time,
            bytes_transferred,
            io_failed,
            dispatch_failed,
        );
    }
}

fn host_fs_worker(shared: Arc<HostFsRuntimeShared>, worker_name: String) {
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
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::thread;
    use std::time::{SystemTime, UNIX_EPOCH};

    static NEXT_TEMP_FILE_ID: AtomicU64 = AtomicU64::new(1);

    fn temp_file_handle(handle_id: u64) -> (HostFsFileHandle, PathBuf) {
        let unique_suffix = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("system clock should be after unix epoch")
            .as_nanos();
        let unique_id = NEXT_TEMP_FILE_ID.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "ts4-host-fs-runtime-{handle_id}-{unique_suffix}-{unique_id}.tmp"
        ));
        let file = OpenOptions::new()
            .create(true)
            .truncate(true)
            .read(true)
            .write(true)
            .open(&path)
            .expect("temporary host filesystem test file should open");
        (HostFsFileHandle::new(handle_id, path.clone(), file), path)
    }

    #[test]
    fn ordered_file_handle_operations_preserve_sequence_and_skip_cancelled_slots() {
        let (handle, path) = temp_file_handle(900);
        handle
            .set_write_backpressure_limits(5, 4)
            .expect("small backpressure thresholds should be accepted");

        let first = handle.reserve_ordered_operation(4);
        let second = handle.reserve_ordered_operation(4);
        let third = handle.reserve_ordered_operation(4);
        let queued = handle.backpressure_snapshot();
        assert_eq!(queued.pending_write_bytes, 12);
        assert_eq!(queued.pending_write_operations, 3);
        assert!(queued.is_backpressured);

        handle.cancel_ordered_operation(second);
        let after_cancel = handle.backpressure_snapshot();
        assert_eq!(after_cancel.pending_write_bytes, 8);
        assert_eq!(after_cancel.pending_write_operations, 2);
        assert!(after_cancel.is_backpressured);

        let observed = Arc::new(Mutex::new(Vec::new()));
        let (first_started_tx, first_started_rx) = mpsc::channel();
        let (release_first_tx, release_first_rx) = mpsc::channel();

        let first_handle = handle.clone();
        let first_observed = observed.clone();
        let first_thread = thread::spawn(move || {
            first_handle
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
                    Ok(HostFsOutcome::without_bytes(()))
                })
                .expect("first ordered operation should succeed");
        });

        first_started_rx
            .recv_timeout(Duration::from_secs(1))
            .expect("first ordered operation should start");

        let third_handle = handle.clone();
        let third_observed = observed.clone();
        let third_thread = thread::spawn(move || {
            third_handle
                .run_ordered_operation(third, |_| {
                    third_observed
                        .lock()
                        .expect("ordered-operation observation mutex should not be poisoned")
                        .push(3);
                    Ok(HostFsOutcome::without_bytes(()))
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
        let drained = handle.backpressure_snapshot();
        assert_eq!(drained.pending_write_bytes, 0);
        assert_eq!(drained.pending_write_operations, 0);
        assert!(!drained.is_backpressured);
        assert_eq!(drained.drain_notifications, 1);

        let _ = fs::remove_file(path);
    }

    #[test]
    fn wait_for_file_handle_backpressure_relief_observes_hysteresis_release() {
        let (handle, path) = temp_file_handle(901);
        handle
            .set_write_backpressure_limits(4, 2)
            .expect("small backpressure thresholds should be accepted");

        let reservation = handle.reserve_ordered_operation(5);
        assert!(!handle.wait_for_backpressure_relief(Some(Duration::from_millis(5))));
        let worker_handle = handle.clone();
        let worker = thread::spawn(move || {
            worker_handle
                .run_ordered_operation(reservation, |_| {
                    thread::sleep(Duration::from_millis(40));
                    Ok(HostFsOutcome::without_bytes(()))
                })
                .expect("ordered write reservation should complete");
        });

        assert!(handle.wait_for_backpressure_relief(Some(Duration::from_secs(1))));
        worker
            .join()
            .expect("ordered-operation worker thread should finish");
        let drained = handle.backpressure_snapshot();
        assert_eq!(drained.pending_write_bytes, 0);
        assert_eq!(drained.pending_write_operations, 0);
        assert!(!drained.is_backpressured);
        assert_eq!(drained.drain_notifications, 1);

        let _ = fs::remove_file(path);
    }

    #[test]
    fn host_fs_task_join_timeout_times_out_without_consuming_a_late_result() {
        let owner = VThread::new();
        let completion = HostAsyncCompletion::host_io(&owner, "host_fs.test.join_timeout");
        let telemetry = Arc::new(Mutex::new(HostFsTaskTelemetryState::new(
            1,
            HostFsOperationKind::ReadFile,
        )));
        let (result_tx, result_rx) = mpsc::channel();
        let control = Arc::new(HostFsTaskControl {
            request_id: 1,
            completion: completion.clone(),
            telemetry: telemetry.clone(),
            shared: std::sync::Weak::new(),
            ordered_file_reservation: None,
            result_tx: Mutex::new(None),
        });
        let task = HostFsTask {
            operation: HostFsOperationKind::ReadFile,
            path: PathBuf::from("virtual.txt"),
            completion,
            telemetry,
            control,
            result_rx,
        };

        let sender = thread::spawn(move || {
            thread::sleep(Duration::from_millis(40));
            let _ = result_tx.send(Ok(vec![1u8, 2, 3]));
        });

        assert!(matches!(
            task.join_timeout(Duration::from_millis(5)),
            Err(HostFsJoinError::Timeout)
        ));
        assert_eq!(
            task.join_timeout(Duration::from_secs(1))
                .expect("late filesystem result should still be readable"),
            vec![1u8, 2, 3]
        );
        sender
            .join()
            .expect("result producer thread should finish cleanly");
    }

    #[test]
    fn queued_host_fs_task_can_be_cancelled_before_any_worker_executes_it() {
        let owner = VThread::new();
        let runtime = HostFsRuntime::with_worker_count(1)
            .expect("host filesystem runtime should create one worker");
        let (blocker_started_tx, blocker_started_rx) = mpsc::channel();
        let (blocker_release_tx, blocker_release_rx) = mpsc::channel();
        let (cancelled_executed_tx, cancelled_executed_rx) = mpsc::channel();

        let blocker = runtime
            .submit(
                &owner,
                HostFsOperationKind::ReadFile,
                PathBuf::from("blocker.txt"),
                move || {
                    blocker_started_tx
                        .send(())
                        .expect("blocking job should signal startup");
                    blocker_release_rx
                        .recv()
                        .expect("blocking job should wait for release");
                    Ok(HostFsOutcome {
                        value: vec![1u8, 2, 3],
                        bytes_transferred: Some(3),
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
                HostFsOperationKind::ReadFile,
                PathBuf::from("cancelled.txt"),
                move || {
                    cancelled_executed_tx
                        .send(())
                        .expect("cancelled job should not run");
                    Ok(HostFsOutcome {
                        value: vec![9u8],
                        bytes_transferred: Some(1),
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
            Err(HostFsError::Cancelled {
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
        assert_eq!(telemetry.state, HostFsTaskState::Cancelled);
        assert_eq!(telemetry.worker_name, None);
        assert!(telemetry.queue_wait.is_some());
        assert_eq!(telemetry.execution_time, None);
        assert_eq!(
            telemetry.last_error,
            Some("host filesystem task cancelled: cancelled while queued".to_string())
        );

        blocker_release_tx
            .send(())
            .expect("blocking job should be released");
        assert_eq!(
            blocker.join().expect("blocking job should succeed"),
            vec![1u8, 2, 3]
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
        assert_eq!(runtime_telemetry.total_bytes_read, 3);
        assert_eq!(runtime_telemetry.queued_operations, 0);
    }

    #[test]
    fn cancel_pending_returns_false_after_a_host_fs_task_has_started_running() {
        let owner = VThread::new();
        let runtime = HostFsRuntime::with_worker_count(1)
            .expect("host filesystem runtime should create one worker");
        let (started_tx, started_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel();

        let running = runtime
            .submit(
                &owner,
                HostFsOperationKind::ReadFile,
                PathBuf::from("running.txt"),
                move || {
                    started_tx
                        .send(())
                        .expect("running job should signal startup");
                    release_rx
                        .recv()
                        .expect("running job should wait for release");
                    Ok(HostFsOutcome {
                        value: vec![7u8],
                        bytes_transferred: Some(1),
                    })
                },
            )
            .expect("running job should submit");

        started_rx
            .recv_timeout(Duration::from_secs(1))
            .expect("running job should start");
        assert!(!running.cancel_pending(Some("too late".to_string())));

        release_tx.send(()).expect("running job should be released");
        assert_eq!(
            running.join().expect("running job should succeed"),
            vec![7u8]
        );

        let runtime_telemetry = runtime.telemetry_snapshot();
        assert_eq!(runtime_telemetry.submitted_operations, 1);
        assert_eq!(runtime_telemetry.finished_operations, 1);
        assert_eq!(runtime_telemetry.cancelled_operations, 0);
    }
}
