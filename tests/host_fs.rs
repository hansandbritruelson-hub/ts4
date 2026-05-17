use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::thread;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use ts4::runtime::async_context::{
    AsyncContextDomain, AsyncContextRuntime, AsyncContextValue, AsyncHookEventKind,
    AsyncLocalStorageKey, AsyncResourceKind,
};
use ts4::runtime::host_async::HostAsyncCompletionStateSnapshot;
use ts4::runtime::host_fs::{
    HostFsError, HostFsOpenOptions, HostFsOperationKind, HostFsRuntime, HostFsTaskState,
};
use ts4::runtime::vthread::{ShutdownRequest, VThread};

static NEXT_TEMP_WORKSPACE_ID: AtomicU64 = AtomicU64::new(1);

fn shutdown(vthread: &VThread) {
    let shutdown = vthread.shutdown(ShutdownRequest::drain());
    shutdown.wait();
}

struct TempWorkspace {
    root: PathBuf,
}

impl TempWorkspace {
    fn new() -> Self {
        let unique_suffix = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("system clock should be after unix epoch")
            .as_nanos();
        let unique_id = NEXT_TEMP_WORKSPACE_ID.fetch_add(1, Ordering::Relaxed);
        let root = std::env::temp_dir().join(format!(
            "ts4-host-fs-{}-{unique_suffix}-{unique_id}",
            std::process::id(),
        ));
        fs::create_dir_all(&root).expect("temporary host-fs workspace should be created");
        Self { root }
    }

    fn path(&self) -> &Path {
        &self.root
    }
}

impl Drop for TempWorkspace {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

#[test]
fn host_fs_read_file_preserves_async_context_and_reports_telemetry() {
    let workspace = TempWorkspace::new();
    let file_path = workspace.path().join("read.txt");
    fs::write(&file_path, b"hello from host fs").expect("fixture file should be written");

    let async_context = AsyncContextRuntime::new();
    let worker = VThread::with_name_and_async_context(
        Some("host-fs-reader".to_string()),
        async_context.clone(),
    );
    let runtime = HostFsRuntime::with_worker_count(1)
        .expect("host filesystem runtime should create one worker");
    let storage = AsyncLocalStorageKey::new();
    let worker_domain = AsyncContextDomain::VThread(worker.id());

    async_context.enter_bootstrap_scope(AsyncContextDomain::MainThread, || {
        async_context.run_with_binding(
            &storage,
            AsyncContextValue::owned(String::from("fs-read-store")),
            || {
                let submit_async_id = async_context.execution_async_id();
                let task = runtime
                    .read_file(&worker, file_path.clone())
                    .expect("host fs read should submit");
                let bytes = task.join().expect("host fs read should succeed");
                assert_eq!(bytes, b"hello from host fs".to_vec());

                let task_telemetry = task.telemetry_snapshot();
                assert_eq!(task_telemetry.state, HostFsTaskState::Completed);
                assert_eq!(task_telemetry.operation, task.operation());
                assert_eq!(task.operation(), task_telemetry.operation);
                assert_eq!(task.path(), file_path.as_path());
                assert_eq!(
                    task_telemetry.bytes_transferred,
                    Some(b"hello from host fs".len() as u64)
                );
                assert_eq!(task_telemetry.callback_home_domain, Some(worker_domain));
                assert_eq!(
                    task_telemetry.callback_trigger_async_id,
                    Some(submit_async_id)
                );
                assert!(task_telemetry.callback_async_id.is_some());
                assert_eq!(task_telemetry.last_error, None);
                assert!(task_telemetry.queue_wait.is_some());
                assert!(task_telemetry.execution_time.is_some());
                assert_eq!(
                    task.completion().telemetry_snapshot().state,
                    HostAsyncCompletionStateSnapshot::Dispatched
                );

                let completion_telemetry = task.completion_telemetry();
                assert_eq!(completion_telemetry.dispatch_attempts, 1);
                assert_eq!(completion_telemetry.successful_dispatches, 1);
                assert_eq!(completion_telemetry.current_waiter_depth, 0);
                assert!(completion_telemetry.last_lifetime_to_dispatch.is_some());

                let callback_async_id = task_telemetry
                    .callback_async_id
                    .expect("host fs callback should record async resource identity");
                thread::sleep(Duration::from_millis(20));
                let callback_events = async_context
                    .take_hook_events()
                    .into_iter()
                    .filter(|event| event.async_id == callback_async_id)
                    .collect::<Vec<_>>();
                assert_eq!(
                    callback_events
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
                    callback_events
                        .iter()
                        .all(|event| event.resource_kind == AsyncResourceKind::IoHandle)
                );
                assert!(
                    callback_events
                        .iter()
                        .all(|event| event.home_domain == worker_domain)
                );
                assert!(
                    callback_events
                        .iter()
                        .all(|event| event.trigger_async_id == submit_async_id)
                );

                let runtime_telemetry = runtime.telemetry_snapshot();
                assert_eq!(runtime_telemetry.worker_count, 1);
                assert_eq!(runtime_telemetry.queued_operations, 0);
                assert_eq!(runtime_telemetry.in_flight_operations, 0);
                assert_eq!(runtime_telemetry.submitted_operations, 1);
                assert_eq!(runtime_telemetry.finished_operations, 1);
                assert_eq!(runtime_telemetry.io_failures, 0);
                assert_eq!(runtime_telemetry.dispatch_failures, 0);
                assert_eq!(
                    runtime_telemetry.total_bytes_read,
                    b"hello from host fs".len() as u64
                );
                assert_eq!(runtime_telemetry.total_bytes_written, 0);
                assert!(runtime_telemetry.last_queue_wait.is_some());
                assert!(runtime_telemetry.last_execution_time.is_some());
            },
        );
    });

    shutdown(&worker);
}

#[test]
fn host_fs_write_metadata_create_dir_and_remove_file_round_trip() {
    let workspace = TempWorkspace::new();
    let nested_dir = workspace.path().join("nested").join("deeper");
    let file_path = nested_dir.join("round-trip.txt");

    let async_context = AsyncContextRuntime::new();
    let worker = VThread::with_name_and_async_context(
        Some("host-fs-writer".to_string()),
        async_context.clone(),
    );
    let runtime = HostFsRuntime::with_worker_count(1)
        .expect("host filesystem runtime should create one worker");

    async_context.enter_bootstrap_scope(AsyncContextDomain::MainThread, || {
        let mkdir_task = runtime
            .create_dir_all(&worker, nested_dir.clone())
            .expect("mkdir should submit");
        mkdir_task.join().expect("mkdir should succeed");

        let write_task = runtime
            .write_file(&worker, file_path.clone(), b"round trip payload".to_vec())
            .expect("write should submit");
        write_task.join().expect("write should succeed");

        let metadata_task = runtime
            .metadata(&worker, file_path.clone())
            .expect("metadata should submit");
        let metadata = metadata_task.join().expect("metadata should succeed");
        assert!(metadata.is_file);
        assert!(!metadata.is_dir);
        assert_eq!(metadata.len, b"round trip payload".len() as u64);

        let remove_task = runtime
            .remove_file(&worker, file_path.clone())
            .expect("remove should submit");
        remove_task.join().expect("remove should succeed");
        assert!(
            !file_path.exists(),
            "host fs remove_file should unlink the target path"
        );

        let runtime_telemetry = runtime.telemetry_snapshot();
        assert_eq!(runtime_telemetry.worker_count, 1);
        assert_eq!(runtime_telemetry.submitted_operations, 4);
        assert_eq!(runtime_telemetry.finished_operations, 4);
        assert_eq!(runtime_telemetry.io_failures, 0);
        assert_eq!(runtime_telemetry.dispatch_failures, 0);
        assert_eq!(
            runtime_telemetry.total_bytes_written,
            b"round trip payload".len() as u64
        );
        assert_eq!(runtime_telemetry.total_bytes_read, 0);
        assert!(runtime_telemetry.max_queue_depth >= 1);
        assert!(runtime_telemetry.max_in_flight_operations >= 1);
    });

    shutdown(&worker);
}

#[test]
fn host_fs_metadata_missing_path_surfaces_io_errors_through_callback_path() {
    let workspace = TempWorkspace::new();
    let missing_path = workspace.path().join("missing.txt");

    let async_context = AsyncContextRuntime::new();
    let worker = VThread::with_name_and_async_context(
        Some("host-fs-metadata-miss".to_string()),
        async_context.clone(),
    );
    let runtime = HostFsRuntime::with_worker_count(1)
        .expect("host filesystem runtime should create one worker");

    async_context.enter_bootstrap_scope(AsyncContextDomain::MainThread, || {
        let task = runtime
            .metadata(&worker, missing_path.clone())
            .expect("metadata should submit");
        let error = task
            .join()
            .expect_err("missing path metadata should surface an I/O error");
        assert!(matches!(
            error,
            HostFsError::Io(ref io_error) if io_error.kind() == std::io::ErrorKind::NotFound
        ));
        assert_eq!(error.io_kind(), Some(std::io::ErrorKind::NotFound));

        let task_telemetry = task.telemetry_snapshot();
        assert_eq!(task_telemetry.state, HostFsTaskState::Completed);
        assert_eq!(task_telemetry.operation, task.operation());
        assert_eq!(
            task_telemetry.callback_home_domain,
            Some(AsyncContextDomain::VThread(worker.id()))
        );
        assert!(task_telemetry.last_error.is_some());
        assert_eq!(
            task.completion().telemetry_snapshot().state,
            HostAsyncCompletionStateSnapshot::Dispatched
        );

        let runtime_telemetry = runtime.telemetry_snapshot();
        assert_eq!(runtime_telemetry.submitted_operations, 1);
        assert_eq!(runtime_telemetry.finished_operations, 1);
        assert_eq!(runtime_telemetry.io_failures, 1);
        assert_eq!(runtime_telemetry.dispatch_failures, 0);
    });

    shutdown(&worker);
}

#[test]
fn host_fs_runtime_can_execute_multiple_requests_without_leaking_threads() {
    let workspace = TempWorkspace::new();
    let file_path = workspace.path().join("multi.txt");
    fs::write(&file_path, b"multi-run").expect("fixture file should be written");

    let async_context = AsyncContextRuntime::new();
    let worker = VThread::with_name_and_async_context(
        Some("host-fs-multi".to_string()),
        async_context.clone(),
    );
    let runtime = HostFsRuntime::with_worker_count(2)
        .expect("host filesystem runtime should create two workers");

    async_context.enter_bootstrap_scope(AsyncContextDomain::MainThread, || {
        let first = runtime
            .read_file(&worker, file_path.clone())
            .expect("first read should submit");
        let second = runtime
            .read_file(&worker, file_path.clone())
            .expect("second read should submit");
        assert_eq!(
            first.join().expect("first read should succeed"),
            b"multi-run"
        );
        assert_eq!(
            second.join().expect("second read should succeed"),
            b"multi-run"
        );

        thread::sleep(Duration::from_millis(10));
        let telemetry = runtime.telemetry_snapshot();
        assert_eq!(telemetry.worker_count, 2);
        assert_eq!(telemetry.submitted_operations, 2);
        assert_eq!(telemetry.finished_operations, 2);
        assert_eq!(telemetry.dispatch_failures, 0);
    });

    shutdown(&worker);
}

#[test]
fn host_fs_streaming_handles_rename_and_directory_enumeration_round_trip() {
    let workspace = TempWorkspace::new();
    let source_path = workspace.path().join("stream.txt");
    let renamed_path = workspace.path().join("renamed.txt");
    let extra_dir = workspace.path().join("nested-dir");
    let payload = b"streaming payload";

    let async_context = AsyncContextRuntime::new();
    let worker = VThread::with_name_and_async_context(
        Some("host-fs-stream".to_string()),
        async_context.clone(),
    );
    let runtime = HostFsRuntime::with_worker_count(2)
        .expect("host filesystem runtime should create two workers");

    async_context.enter_bootstrap_scope(AsyncContextDomain::MainThread, || {
        runtime
            .create_dir_all(&worker, extra_dir.clone())
            .expect("directory creation should submit")
            .join()
            .expect("directory creation should succeed");

        let open_write_task = runtime
            .open_file(
                &worker,
                source_path.clone(),
                HostFsOpenOptions::write_truncate_create(),
            )
            .expect("write handle open should submit");
        assert_eq!(open_write_task.operation(), HostFsOperationKind::OpenFile);
        let write_handle = open_write_task
            .join()
            .expect("write handle open should succeed");
        assert_eq!(write_handle.path(), source_path.as_path());
        assert!(!write_handle.is_closed());

        let first_write = runtime
            .write_handle(&worker, write_handle.clone(), b"streaming ".to_vec())
            .expect("first handle write should submit");
        assert_eq!(
            first_write
                .join()
                .expect("first handle write should succeed"),
            b"streaming ".len()
        );
        let second_write = runtime
            .write_handle(&worker, write_handle.clone(), b"payload".to_vec())
            .expect("second handle write should submit");
        assert_eq!(
            second_write
                .join()
                .expect("second handle write should succeed"),
            b"payload".len()
        );
        runtime
            .flush_handle(&worker, write_handle.clone())
            .expect("flush should submit")
            .join()
            .expect("flush should succeed");
        runtime
            .close_handle(&worker, write_handle.clone())
            .expect("close should submit")
            .join()
            .expect("close should succeed");
        assert!(write_handle.is_closed());

        let closed_write_error = runtime
            .write_handle(&worker, write_handle.clone(), b"!".to_vec())
            .expect("closed-handle write should still submit")
            .join()
            .expect_err("closed-handle write should surface an error");
        assert!(matches!(
            closed_write_error,
            HostFsError::Io(ref io_error) if io_error.kind() == std::io::ErrorKind::BrokenPipe
        ));

        runtime
            .rename(&worker, source_path.clone(), renamed_path.clone())
            .expect("rename should submit")
            .join()
            .expect("rename should succeed");
        assert!(
            !source_path.exists(),
            "rename should remove the original path from the directory"
        );
        assert!(
            renamed_path.exists(),
            "rename should publish the destination path"
        );

        let open_read_task = runtime
            .open_file(
                &worker,
                renamed_path.clone(),
                HostFsOpenOptions::read_only(),
            )
            .expect("read handle open should submit");
        let read_handle = open_read_task
            .join()
            .expect("read handle open should succeed");
        let first_chunk = runtime
            .read_handle(&worker, read_handle.clone(), 6)
            .expect("first chunk read should submit")
            .join()
            .expect("first chunk read should succeed");
        let second_chunk = runtime
            .read_handle(&worker, read_handle.clone(), 128)
            .expect("second chunk read should submit")
            .join()
            .expect("second chunk read should succeed");
        let eof_chunk = runtime
            .read_handle(&worker, read_handle.clone(), 16)
            .expect("eof chunk read should submit")
            .join()
            .expect("eof chunk read should succeed");
        assert_eq!(first_chunk, b"stream");
        assert_eq!(second_chunk, b"ing payload");
        assert!(
            eof_chunk.is_empty(),
            "streaming reads should exhaust at EOF"
        );
        runtime
            .close_handle(&worker, read_handle.clone())
            .expect("read-handle close should submit")
            .join()
            .expect("read-handle close should succeed");
        assert!(read_handle.is_closed());

        let entries = runtime
            .read_dir(&worker, workspace.path().to_path_buf())
            .expect("read_dir should submit")
            .join()
            .expect("read_dir should succeed");
        let entry_names = entries
            .iter()
            .map(|entry| entry.file_name.to_string_lossy().to_string())
            .collect::<Vec<_>>();
        assert_eq!(entry_names, vec!["nested-dir", "renamed.txt"]);
        let file_entry = entries
            .iter()
            .find(|entry| entry.path == renamed_path)
            .expect("renamed file should appear in directory enumeration");
        assert!(file_entry.is_file);
        assert!(!file_entry.is_dir);
        let dir_entry = entries
            .iter()
            .find(|entry| entry.path == extra_dir)
            .expect("created directory should appear in directory enumeration");
        assert!(dir_entry.is_dir);
        assert!(!dir_entry.is_file);

        let telemetry = runtime.telemetry_snapshot();
        assert_eq!(telemetry.worker_count, 2);
        assert_eq!(telemetry.submitted_operations, 14);
        assert_eq!(telemetry.finished_operations, 14);
        assert_eq!(telemetry.io_failures, 1);
        assert_eq!(telemetry.dispatch_failures, 0);
        assert_eq!(telemetry.total_bytes_written, payload.len() as u64);
        assert_eq!(telemetry.total_bytes_read, payload.len() as u64);
        assert!(telemetry.max_queue_depth >= 1);
        assert!(telemetry.max_in_flight_operations >= 1);
    });

    shutdown(&worker);
}

#[test]
fn host_fs_streaming_handles_preserve_order_across_concurrent_write_flush_and_close() {
    let workspace = TempWorkspace::new();
    let file_path = workspace.path().join("ordered-stream.txt");

    let async_context = AsyncContextRuntime::new();
    let worker = VThread::with_name_and_async_context(
        Some("host-fs-ordered-stream".to_string()),
        async_context.clone(),
    );
    let runtime = HostFsRuntime::with_worker_count(4)
        .expect("host filesystem runtime should create four workers");

    async_context.enter_bootstrap_scope(AsyncContextDomain::MainThread, || {
        let handle = runtime
            .open_file(
                &worker,
                file_path.clone(),
                HostFsOpenOptions::write_truncate_create(),
            )
            .expect("write handle open should submit")
            .join()
            .expect("write handle open should succeed");
        handle
            .set_write_backpressure_limits(8, 4)
            .expect("small backpressure thresholds should be accepted");

        let first_write = runtime
            .write_handle(&worker, handle.clone(), b"alpha".to_vec())
            .expect("first concurrent write should submit");
        let second_write = runtime
            .write_handle(&worker, handle.clone(), b"beta".to_vec())
            .expect("second concurrent write should submit");
        let flush = runtime
            .flush_handle(&worker, handle.clone())
            .expect("flush should submit");
        let close = runtime
            .close_handle(&worker, handle.clone())
            .expect("close should submit");

        assert_eq!(
            first_write
                .join()
                .expect("first concurrent write should succeed"),
            b"alpha".len()
        );
        assert_eq!(
            second_write
                .join()
                .expect("second concurrent write should succeed"),
            b"beta".len()
        );
        flush.join().expect("flush should succeed");
        close.join().expect("close should succeed");
        assert!(handle.is_closed());
        assert!(handle.wait_for_backpressure_relief(Some(Duration::from_secs(1))));

        let backpressure = handle.backpressure_snapshot();
        assert_eq!(backpressure.pending_write_bytes, 0);
        assert_eq!(backpressure.pending_write_operations, 0);
        assert_eq!(backpressure.high_watermark_bytes, 8);
        assert_eq!(backpressure.low_watermark_bytes, 4);
        assert!(!backpressure.is_backpressured);

        let payload = fs::read(&file_path).expect("ordered stream payload should be readable");
        assert_eq!(payload, b"alphabeta");
    });

    shutdown(&worker);
}
