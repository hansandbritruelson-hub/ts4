use std::net::TcpStream;
use std::thread;
use std::time::Duration;

use ts4::runtime::async_context::{
    AsyncContextDomain, AsyncContextRuntime, AsyncContextValue, AsyncHookEventKind,
    AsyncLocalStorageKey, AsyncResourceKind,
};
use ts4::runtime::host_async::HostAsyncCompletionStateSnapshot;
use ts4::runtime::host_net::{HostNetError, HostNetRuntime, HostNetTaskState, HostTcpShutdown};
use ts4::runtime::vthread::{ShutdownRequest, VThread};

fn shutdown(vthread: &VThread) {
    let shutdown = vthread.shutdown(ShutdownRequest::drain());
    shutdown.wait();
}

#[test]
fn host_net_dns_and_tcp_round_trip_preserves_async_context_and_reports_telemetry() {
    let async_context = AsyncContextRuntime::new();
    let worker = VThread::with_name_and_async_context(
        Some("host-net-worker".to_string()),
        async_context.clone(),
    );
    let runtime = HostNetRuntime::with_worker_count(2)
        .expect("host network runtime should create two workers");
    let storage = AsyncLocalStorageKey::new();
    let worker_domain = AsyncContextDomain::VThread(worker.id());

    async_context.enter_bootstrap_scope(AsyncContextDomain::MainThread, || {
        async_context.run_with_binding(
            &storage,
            AsyncContextValue::owned(String::from("net-store")),
            || {
                let submit_async_id = async_context.execution_async_id();

                let listener_task = runtime
                    .bind_tcp_listener(&worker, "127.0.0.1:0")
                    .expect("listener bind should submit");
                let listener = listener_task.join().expect("listener bind should succeed");

                let lookup_task = runtime
                    .lookup_host(&worker, "127.0.0.1", listener.local_addr().port())
                    .expect("DNS lookup should submit");
                let lookup = lookup_task.join().expect("DNS lookup should succeed");
                assert_eq!(
                    lookup.addresses,
                    vec![listener.local_addr()],
                    "loopback lookup should resolve the bound listener endpoint"
                );

                let accept_task = runtime
                    .accept_tcp(&worker, listener.clone())
                    .expect("accept should submit");
                let connect_task = runtime
                    .connect_tcp(&worker, listener.local_addr().to_string())
                    .expect("connect should submit");
                let client = connect_task.join().expect("connect should succeed");
                let accepted = accept_task.join().expect("accept should succeed");

                assert_eq!(accepted.listener_local_addr, listener.local_addr());
                assert_eq!(accepted.peer_addr, client.local_addr());
                assert_eq!(accepted.stream.peer_addr(), client.local_addr());
                assert_eq!(client.peer_addr(), listener.local_addr());

                let server_write = runtime
                    .write_tcp(&worker, accepted.stream.clone(), b"pong".to_vec())
                    .expect("server write should submit");
                let client_read = runtime
                    .read_tcp(&worker, client.clone(), 16)
                    .expect("client read should submit");
                let client_write = runtime
                    .write_tcp(&worker, client.clone(), b"ping".to_vec())
                    .expect("client write should submit");
                let server_read = runtime
                    .read_tcp(&worker, accepted.stream.clone(), 16)
                    .expect("server read should submit");

                assert_eq!(client_write.join().expect("client write should succeed"), 4);
                assert_eq!(
                    server_read.join().expect("server read should succeed"),
                    b"ping"
                );
                assert_eq!(server_write.join().expect("server write should succeed"), 4);
                assert_eq!(
                    client_read.join().expect("client read should succeed"),
                    b"pong"
                );

                runtime
                    .shutdown_tcp(&worker, client.clone(), HostTcpShutdown::Both)
                    .expect("client shutdown should submit")
                    .join()
                    .expect("client shutdown should succeed");
                runtime
                    .close_tcp_stream(&worker, client.clone())
                    .expect("client close should submit")
                    .join()
                    .expect("client close should succeed");
                runtime
                    .close_tcp_stream(&worker, accepted.stream.clone())
                    .expect("server close should submit")
                    .join()
                    .expect("server close should succeed");
                runtime
                    .close_tcp_listener(&worker, listener.clone())
                    .expect("listener close should submit")
                    .join()
                    .expect("listener close should succeed");

                let task_telemetry = lookup_task.telemetry_snapshot();
                assert_eq!(task_telemetry.state, HostNetTaskState::Completed);
                assert_eq!(task_telemetry.callback_home_domain, Some(worker_domain));
                assert_eq!(
                    task_telemetry.callback_trigger_async_id,
                    Some(submit_async_id)
                );
                assert_eq!(task_telemetry.last_error, None);
                assert_eq!(task_telemetry.resolved_addresses, Some(1));
                assert_eq!(
                    lookup_task.completion().telemetry_snapshot().state,
                    HostAsyncCompletionStateSnapshot::Dispatched
                );

                let completion_telemetry = lookup_task.completion_telemetry();
                assert_eq!(completion_telemetry.dispatch_attempts, 1);
                assert_eq!(completion_telemetry.successful_dispatches, 1);
                assert_eq!(completion_telemetry.current_waiter_depth, 0);
                assert!(completion_telemetry.last_lifetime_to_dispatch.is_some());

                let callback_async_id = task_telemetry
                    .callback_async_id
                    .expect("DNS callback should record an async resource id");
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
                let store = async_context
                    .get_store(&storage)
                    .expect("bootstrap scope should still expose the async-local binding");
                assert_eq!(
                    store.downcast_ref::<String>().map(String::as_str),
                    Some("net-store")
                );

                let runtime_telemetry = runtime.telemetry_snapshot();
                assert_eq!(runtime_telemetry.worker_count, 2);
                assert_eq!(runtime_telemetry.submitted_operations, 12);
                assert_eq!(runtime_telemetry.finished_operations, 12);
                assert_eq!(runtime_telemetry.cancelled_operations, 0);
                assert_eq!(runtime_telemetry.io_failures, 0);
                assert_eq!(runtime_telemetry.dispatch_failures, 0);
                assert_eq!(runtime_telemetry.total_bytes_read, 8);
                assert_eq!(runtime_telemetry.total_bytes_written, 8);
                assert_eq!(runtime_telemetry.total_resolved_addresses, 1);
                assert!(runtime_telemetry.max_queue_depth >= 1);
                assert!(runtime_telemetry.max_in_flight_operations >= 1);
            },
        );
    });

    shutdown(&worker);
}

#[test]
fn host_net_stream_backpressure_tracks_queued_writes_and_relief() {
    let async_context = AsyncContextRuntime::new();
    let worker = VThread::with_name_and_async_context(
        Some("host-net-backpressure".to_string()),
        async_context.clone(),
    );
    let runtime = HostNetRuntime::with_worker_count(2)
        .expect("host network runtime should create two workers");

    async_context.enter_bootstrap_scope(AsyncContextDomain::MainThread, || {
        let listener = runtime
            .bind_tcp_listener(&worker, "127.0.0.1:0")
            .expect("listener bind should submit")
            .join_timeout(Duration::from_secs(1))
            .expect("listener bind should succeed");
        let accept_task = runtime
            .accept_tcp(&worker, listener.clone())
            .expect("accept should submit");
        let client = runtime
            .connect_tcp(&worker, listener.local_addr().to_string())
            .expect("connect should submit")
            .join_timeout(Duration::from_secs(1))
            .expect("connect should succeed");
        let accepted = accept_task
            .join_timeout(Duration::from_secs(1))
            .expect("accept should succeed");

        client
            .set_write_backpressure_limits(8, 4)
            .expect("small write-backpressure thresholds should be accepted");

        let blocker_listener_a = runtime
            .bind_tcp_listener(&worker, "127.0.0.1:0")
            .expect("first blocker listener bind should submit")
            .join_timeout(Duration::from_secs(1))
            .expect("first blocker listener bind should succeed");
        let blocker_listener_b = runtime
            .bind_tcp_listener(&worker, "127.0.0.1:0")
            .expect("second blocker listener bind should submit")
            .join_timeout(Duration::from_secs(1))
            .expect("second blocker listener bind should succeed");
        let blocker_accept_a = runtime
            .accept_tcp(&worker, blocker_listener_a.clone())
            .expect("first blocker accept should submit");
        let blocker_accept_b = runtime
            .accept_tcp(&worker, blocker_listener_b.clone())
            .expect("second blocker accept should submit");
        for _ in 0..100 {
            if blocker_accept_a.telemetry_snapshot().state == HostNetTaskState::Running
                && blocker_accept_b.telemetry_snapshot().state == HostNetTaskState::Running
            {
                break;
            }
            thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(
            blocker_accept_a.telemetry_snapshot().state,
            HostNetTaskState::Running
        );
        assert_eq!(
            blocker_accept_b.telemetry_snapshot().state,
            HostNetTaskState::Running
        );

        let write_a = runtime
            .write_tcp(&worker, client.clone(), b"abcd".to_vec())
            .expect("first queued write should submit");
        let write_b = runtime
            .write_tcp(&worker, client.clone(), b"efgh".to_vec())
            .expect("second queued write should submit");
        let write_c = runtime
            .write_tcp(&worker, client.clone(), b"ijkl".to_vec())
            .expect("third queued write should submit");

        let pressured = client.backpressure_snapshot();
        assert_eq!(pressured.pending_write_bytes, 12);
        assert_eq!(pressured.pending_write_operations, 3);
        assert!(pressured.is_backpressured);
        assert!(!client.wait_for_backpressure_relief(Some(Duration::from_millis(20))));

        let unblock_a = TcpStream::connect(blocker_listener_a.local_addr())
            .expect("first raw loopback connection should unblock the queued accept");
        let unblock_b = TcpStream::connect(blocker_listener_b.local_addr())
            .expect("second raw loopback connection should unblock the queued accept");
        let blocker_connection_a = blocker_accept_a
            .join_timeout(Duration::from_secs(1))
            .expect("first blocker accept should eventually complete");
        let blocker_connection_b = blocker_accept_b
            .join_timeout(Duration::from_secs(1))
            .expect("second blocker accept should eventually complete");
        drop(unblock_a);
        drop(unblock_b);

        assert_eq!(
            write_a
                .join_timeout(Duration::from_secs(1))
                .expect("first queued write should succeed"),
            4
        );
        assert_eq!(
            write_b
                .join_timeout(Duration::from_secs(1))
                .expect("second queued write should succeed"),
            4
        );
        assert_eq!(
            write_c
                .join_timeout(Duration::from_secs(1))
                .expect("third queued write should succeed"),
            4
        );
        assert!(client.wait_for_backpressure_relief(Some(Duration::from_secs(1))));

        let drained = client.backpressure_snapshot();
        assert_eq!(drained.pending_write_bytes, 0);
        assert_eq!(drained.pending_write_operations, 0);
        assert!(!drained.is_backpressured);
        assert_eq!(drained.drain_notifications, 1);

        let mut received = Vec::new();
        while received.len() < 12 {
            let chunk = runtime
                .read_tcp(&worker, accepted.stream.clone(), 12 - received.len())
                .expect("server read should submit")
                .join_timeout(Duration::from_secs(1))
                .expect("server read should succeed");
            assert!(
                !chunk.is_empty(),
                "queued client writes should eventually become visible to the server"
            );
            received.extend_from_slice(&chunk);
        }
        assert_eq!(received, b"abcdefghijkl");

        runtime
            .close_tcp_stream(&worker, blocker_connection_a.stream.clone())
            .expect("first blocker connection close should submit")
            .join_timeout(Duration::from_secs(1))
            .expect("first blocker connection close should succeed");
        runtime
            .close_tcp_stream(&worker, blocker_connection_b.stream.clone())
            .expect("second blocker connection close should submit")
            .join_timeout(Duration::from_secs(1))
            .expect("second blocker connection close should succeed");
        runtime
            .close_tcp_listener(&worker, blocker_listener_a.clone())
            .expect("first blocker listener close should submit")
            .join_timeout(Duration::from_secs(1))
            .expect("first blocker listener close should succeed");
        runtime
            .close_tcp_listener(&worker, blocker_listener_b.clone())
            .expect("second blocker listener close should submit")
            .join_timeout(Duration::from_secs(1))
            .expect("second blocker listener close should succeed");
        runtime
            .close_tcp_stream(&worker, client.clone())
            .expect("client close should submit")
            .join_timeout(Duration::from_secs(1))
            .expect("client close should succeed");
        runtime
            .close_tcp_stream(&worker, accepted.stream.clone())
            .expect("server close should submit")
            .join_timeout(Duration::from_secs(1))
            .expect("server close should succeed");
        runtime
            .close_tcp_listener(&worker, listener.clone())
            .expect("listener close should submit")
            .join_timeout(Duration::from_secs(1))
            .expect("listener close should succeed");
    });

    shutdown(&worker);
}

#[cfg(any(unix, windows))]
#[test]
fn host_net_read_waits_for_readiness_before_a_late_peer_write() {
    let async_context = AsyncContextRuntime::new();
    let worker = VThread::with_name_and_async_context(
        Some("host-net-readiness".to_string()),
        async_context.clone(),
    );
    let runtime = HostNetRuntime::with_worker_count(2)
        .expect("host network runtime should create two workers");

    async_context.enter_bootstrap_scope(AsyncContextDomain::MainThread, || {
        let listener = runtime
            .bind_tcp_listener(&worker, "127.0.0.1:0")
            .expect("listener bind should submit")
            .join_timeout(Duration::from_secs(1))
            .expect("listener bind should succeed");
        let accept_task = runtime
            .accept_tcp(&worker, listener.clone())
            .expect("accept should submit");
        let client = runtime
            .connect_tcp(&worker, listener.local_addr().to_string())
            .expect("connect should submit")
            .join_timeout(Duration::from_secs(1))
            .expect("connect should succeed");
        let accepted = accept_task
            .join_timeout(Duration::from_secs(1))
            .expect("accept should succeed");

        let server_read = runtime
            .read_tcp(&worker, accepted.stream.clone(), 4)
            .expect("server read should submit");
        for _ in 0..100 {
            if server_read.telemetry_snapshot().state == HostNetTaskState::Running {
                break;
            }
            thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(
            server_read.telemetry_snapshot().state,
            HostNetTaskState::Running
        );

        let client_write = runtime
            .write_tcp(&worker, client.clone(), b"late".to_vec())
            .expect("late client write should submit");
        assert_eq!(
            client_write
                .join_timeout(Duration::from_secs(1))
                .expect("late client write should succeed"),
            4
        );
        assert_eq!(
            server_read
                .join_timeout(Duration::from_secs(1))
                .expect("server read should succeed once data arrives"),
            b"late"
        );

        let read_telemetry = server_read.telemetry_snapshot();
        assert!(
            read_telemetry.readiness_waits > 0,
            "late reads should report at least one readiness wait"
        );
        let runtime_telemetry = runtime.telemetry_snapshot();
        assert!(
            runtime_telemetry.readiness_waits >= read_telemetry.readiness_waits,
            "runtime telemetry should aggregate per-task readiness waits"
        );

        runtime
            .close_tcp_stream(&worker, client.clone())
            .expect("client close should submit")
            .join_timeout(Duration::from_secs(1))
            .expect("client close should succeed");
        runtime
            .close_tcp_stream(&worker, accepted.stream.clone())
            .expect("server close should submit")
            .join_timeout(Duration::from_secs(1))
            .expect("server close should succeed");
        runtime
            .close_tcp_listener(&worker, listener.clone())
            .expect("listener close should submit")
            .join_timeout(Duration::from_secs(1))
            .expect("listener close should succeed");
    });

    shutdown(&worker);
}

#[test]
fn host_net_closed_listener_and_stream_operations_surface_broken_pipe_errors() {
    let async_context = AsyncContextRuntime::new();
    let worker = VThread::with_name_and_async_context(
        Some("host-net-closed".to_string()),
        async_context.clone(),
    );
    let runtime = HostNetRuntime::with_worker_count(2)
        .expect("host network runtime should create two workers");

    async_context.enter_bootstrap_scope(AsyncContextDomain::MainThread, || {
        let listener = runtime
            .bind_tcp_listener(&worker, "127.0.0.1:0")
            .expect("listener bind should submit")
            .join()
            .expect("listener bind should succeed");

        let accept_task = runtime
            .accept_tcp(&worker, listener.clone())
            .expect("accept should submit");
        let client = runtime
            .connect_tcp(&worker, listener.local_addr().to_string())
            .expect("connect should submit")
            .join()
            .expect("connect should succeed");
        let accepted = accept_task.join().expect("accept should succeed");

        runtime
            .close_tcp_stream(&worker, client.clone())
            .expect("client close should submit")
            .join()
            .expect("client close should succeed");
        assert!(client.is_closed());
        let closed_stream_error = runtime
            .write_tcp(&worker, client.clone(), b"!".to_vec())
            .expect("closed-stream write should still submit")
            .join()
            .expect_err("closed-stream write should surface an error");
        assert!(matches!(
            closed_stream_error,
            HostNetError::Io(ref io_error) if io_error.kind() == std::io::ErrorKind::BrokenPipe
        ));

        runtime
            .close_tcp_stream(&worker, accepted.stream.clone())
            .expect("server close should submit")
            .join()
            .expect("server close should succeed");
        runtime
            .close_tcp_listener(&worker, listener.clone())
            .expect("listener close should submit")
            .join()
            .expect("listener close should succeed");
        assert!(listener.is_closed());

        let closed_listener_error = runtime
            .accept_tcp(&worker, listener.clone())
            .expect("closed-listener accept should still submit")
            .join()
            .expect_err("closed-listener accept should surface an error");
        assert!(matches!(
            closed_listener_error,
            HostNetError::Io(ref io_error) if io_error.kind() == std::io::ErrorKind::BrokenPipe
        ));

        let telemetry = runtime.telemetry_snapshot();
        assert_eq!(telemetry.submitted_operations, 8);
        assert_eq!(telemetry.finished_operations, 8);
        assert_eq!(telemetry.io_failures, 2);
        assert_eq!(telemetry.dispatch_failures, 0);
    });

    shutdown(&worker);
}
