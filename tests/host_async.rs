use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

use ts4::runtime::async_context::{
    AsyncContextDomain, AsyncContextRuntime, AsyncContextValue, AsyncHookEventKind,
    AsyncLocalStorageKey, AsyncResourceKind,
};
use ts4::runtime::diagnostics::{
    DiagnosticResourceKind, DiagnosticResourceSnapshot, VThreadDiagnosticKind,
    VThreadDiagnosticThresholds, analyze_vthread_diagnostics,
};
use ts4::runtime::host_async::{
    HostAsyncCompletion, HostAsyncCompletionError, HostAsyncCompletionKind,
    HostAsyncCompletionStateSnapshot, HostAsyncWaitOutcome,
};
use ts4::runtime::vthread::{ShutdownRequest, VThread, VThreadError, VThreadResult};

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

fn shutdown(vthread: &VThread) {
    let shutdown = vthread.shutdown(ShutdownRequest::drain());
    shutdown.wait();
}

#[test]
fn host_io_completion_routes_waits_through_diagnostics_and_restores_io_async_context()
-> VThreadResult<()> {
    let async_context = AsyncContextRuntime::new();
    let worker = VThread::with_name_and_async_context(
        Some("host-io-worker".to_string()),
        async_context.clone(),
    );
    let storage = AsyncLocalStorageKey::new();
    let worker_domain = AsyncContextDomain::VThread(worker.id());

    async_context.enter_bootstrap_scope(AsyncContextDomain::MainThread, || {
        async_context.run_with_binding(
            &storage,
            AsyncContextValue::owned(String::from("io-store")),
            || {
                let submit_async_id = async_context.execution_async_id();
                let completion = HostAsyncCompletion::host_io(&worker, "uv.poll.readable");
                let (started_tx, started_rx) = mpsc::channel();

                assert_eq!(completion.kind(), HostAsyncCompletionKind::HostIo);
                assert_eq!(completion.site().kind.default_work_class(), "host-io-wait");

                let waiter = worker.run({
                    let completion = completion.clone();
                    move || {
                        started_tx
                            .send(())
                            .expect("host completion wait should signal startup");
                        completion.wait()?;
                        Ok::<_, VThreadError>(())
                    }
                })?;

                started_rx
                    .recv_timeout(Duration::from_secs(1))
                    .expect("host completion wait should start");
                wait_until(Duration::from_secs(1), || {
                    completion.snapshot().waiting.len() == 1
                });
                thread::sleep(Duration::from_millis(30));

                let diagnostics = analyze_vthread_diagnostics(
                    [worker.diagnostic_snapshot()],
                    [DiagnosticResourceSnapshot::from(completion.snapshot())],
                    &VThreadDiagnosticThresholds {
                        long_running_work: Duration::from_secs(1),
                        blocked_wait: Duration::from_millis(20),
                        task_queue_backlog: Duration::from_secs(1),
                        task_queue_depth: usize::MAX,
                        microtask_backlog: Duration::from_secs(1),
                        microtask_depth: usize::MAX,
                        overdue_timer: Duration::from_secs(1),
                    },
                );
                assert!(diagnostics.iter().any(|diagnostic| {
                    diagnostic.kind == VThreadDiagnosticKind::BlockedWait
                        && diagnostic.vthread_id == worker.id()
                        && diagnostic.blocked_on.is_some_and(|resource| {
                            resource.kind == DiagnosticResourceKind::HostWait
                        })
                        && diagnostic
                            .owned_resources
                            .iter()
                            .any(|resource| resource.kind == DiagnosticResourceKind::HostWait)
                }));

                let callback = completion
                    .dispatch({
                        let async_context = async_context.clone();
                        let storage = storage.clone();
                        move || {
                            let snapshot = async_context.current_snapshot().expect(
                                "host I/O callback should install its stored async snapshot",
                            );
                            assert_eq!(snapshot.home_domain(), worker_domain);
                            assert_eq!(snapshot.trigger_async_id(), submit_async_id);
                            let store = async_context
                                .get_store(&storage)
                                .expect("host I/O callback should observe the captured binding");
                            assert_eq!(
                                store.downcast_ref::<String>().map(String::as_str),
                                Some("io-store")
                            );
                            Ok::<_, VThreadError>(snapshot.async_id())
                        }
                    })
                    .map_err(|error| VThreadError::Rejected(error.to_string()))?;

                waiter.join()?;
                let callback_async_id = callback.join()?;
                let telemetry = completion.telemetry_snapshot();
                assert_eq!(
                    telemetry.state,
                    HostAsyncCompletionStateSnapshot::Dispatched
                );
                assert_eq!(telemetry.dispatch_attempts, 1);
                assert_eq!(telemetry.successful_dispatches, 1);
                assert_eq!(telemetry.current_waiter_depth, 0);
                assert_eq!(telemetry.owner_task_queue_depth_at_last_dispatch, 1);
                assert_eq!(telemetry.owner_max_observed_task_queue_depth, 1);
                assert!(
                    telemetry
                        .last_lifetime_to_dispatch
                        .is_some_and(|latency| latency >= Duration::from_millis(30))
                );
                assert_eq!(
                    telemetry.last_lifetime_to_dispatch,
                    telemetry.max_lifetime_to_dispatch
                );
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
                        .all(|event| event.trigger_async_id == submit_async_id)
                );
                Ok::<_, VThreadError>(())
            },
        )
    })?;

    shutdown(&worker);
    Ok(())
}

#[test]
fn addon_io_completion_preserves_native_async_context_and_is_one_shot() -> VThreadResult<()> {
    let async_context = AsyncContextRuntime::new();
    let worker = VThread::with_name_and_async_context(
        Some("addon-io-worker".to_string()),
        async_context.clone(),
    );
    let storage = AsyncLocalStorageKey::new();
    let worker_domain = AsyncContextDomain::VThread(worker.id());

    async_context.enter_bootstrap_scope(AsyncContextDomain::MainThread, || {
        async_context.run_with_binding(
            &storage,
            AsyncContextValue::owned(String::from("addon-store")),
            || {
                let submit_async_id = async_context.execution_async_id();
                let completion = HostAsyncCompletion::addon_io(&worker, "uv.fs.read.ready");
                assert_eq!(completion.kind(), HostAsyncCompletionKind::AddonIo);
                assert_eq!(
                    completion.site().kind.default_work_class(),
                    "addon-shim-wait"
                );

                let callback = completion
                    .dispatch({
                        let async_context = async_context.clone();
                        let storage = storage.clone();
                        move || {
                            let snapshot = async_context.current_snapshot().expect(
                                "addon completion callback should install its stored snapshot",
                            );
                            assert_eq!(snapshot.home_domain(), worker_domain);
                            assert_eq!(snapshot.trigger_async_id(), submit_async_id);
                            let store = async_context
                                .get_store(&storage)
                                .expect("addon callback should observe the captured binding");
                            assert_eq!(
                                store.downcast_ref::<String>().map(String::as_str),
                                Some("addon-store")
                            );
                            Ok::<_, VThreadError>(snapshot.async_id())
                        }
                    })
                    .map_err(|error| VThreadError::Rejected(error.to_string()))?;

                assert!(matches!(
                    completion.dispatch(|| Ok::<_, VThreadError>(0usize)),
                    Err(HostAsyncCompletionError::AlreadyDispatched)
                ));
                let telemetry = completion.telemetry_snapshot();
                assert_eq!(
                    telemetry.state,
                    HostAsyncCompletionStateSnapshot::Dispatched
                );
                assert_eq!(telemetry.dispatch_attempts, 2);
                assert_eq!(telemetry.successful_dispatches, 1);
                assert_eq!(telemetry.owner_task_queue_depth_at_last_dispatch, 1);
                assert_eq!(telemetry.owner_max_observed_task_queue_depth, 1);
                assert!(telemetry.last_lifetime_to_dispatch.is_some());

                let callback_async_id = callback.join()?;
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
                        .all(|event| event.resource_kind == AsyncResourceKind::NativeAsyncResource)
                );
                Ok::<_, VThreadError>(())
            },
        )
    })?;

    shutdown(&worker);
    Ok(())
}

#[test]
fn host_async_telemetry_captures_backlog_at_enqueue_time() -> VThreadResult<()> {
    let worker = VThread::with_name(Some("host-async-backlog".to_string()));
    let (started_tx, started_rx) = mpsc::channel();
    let (release_tx, release_rx) = mpsc::channel();

    let blocker = worker.run(move || {
        started_tx
            .send(())
            .expect("blocking task should publish startup");
        release_rx.recv().expect("release should arrive");
        Ok::<_, VThreadError>(())
    })?;

    started_rx
        .recv_timeout(Duration::from_secs(1))
        .expect("blocking task should start");

    let first = HostAsyncCompletion::host_io(&worker, "uv.poll.backlog.first");
    let first_callback = first
        .dispatch(|| Ok::<_, VThreadError>(1usize))
        .map_err(|error| VThreadError::Rejected(error.to_string()))?;
    let second = HostAsyncCompletion::host_io(&worker, "uv.poll.backlog.second");
    let second_callback = second
        .dispatch(|| Ok::<_, VThreadError>(2usize))
        .map_err(|error| VThreadError::Rejected(error.to_string()))?;

    let first_telemetry = first.telemetry_snapshot();
    assert_eq!(first_telemetry.owner_task_queue_depth_at_last_dispatch, 1);
    assert_eq!(first_telemetry.owner_max_observed_task_queue_depth, 1);
    assert_eq!(first_telemetry.dispatch_attempts, 1);
    assert_eq!(first_telemetry.successful_dispatches, 1);

    let second_telemetry = second.telemetry_snapshot();
    assert_eq!(second_telemetry.owner_task_queue_depth_at_last_dispatch, 2);
    assert_eq!(second_telemetry.owner_max_observed_task_queue_depth, 2);
    assert_eq!(second_telemetry.dispatch_attempts, 1);
    assert_eq!(second_telemetry.successful_dispatches, 1);

    release_tx.send(()).expect("release should send");
    blocker.join()?;
    assert_eq!(first_callback.join()?, 1);
    assert_eq!(second_callback.join()?, 2);

    shutdown(&worker);
    Ok(())
}

#[test]
fn host_io_completion_wait_timeout_can_expire_before_dispatch_and_then_observe_completion()
-> VThreadResult<()> {
    let async_context = AsyncContextRuntime::new();
    let worker =
        VThread::with_name_and_async_context(Some("timeout-host-io".to_string()), async_context);
    let completion = HostAsyncCompletion::host_io(&worker, "uv.poll.timeout");

    assert_eq!(
        completion.wait_timeout(Duration::from_millis(10))?,
        HostAsyncWaitOutcome::TimedOut
    );
    assert_eq!(completion.snapshot().waiting.len(), 0);

    let callback = completion
        .dispatch(|| Ok::<_, VThreadError>(123usize))
        .map_err(|error| VThreadError::Rejected(error.to_string()))?;
    assert_eq!(
        completion.wait_timeout(Duration::from_secs(1))?,
        HostAsyncWaitOutcome::Dispatched
    );
    assert_eq!(callback.join()?, 123);

    shutdown(&worker);
    Ok(())
}

#[test]
fn host_io_callbacks_share_turns_with_due_timers_once_both_are_ready() -> VThreadResult<()> {
    let worker = VThread::with_name(Some("fair-host-io".to_string()));
    let events = std::sync::Arc::new(std::sync::Mutex::new(Vec::<&'static str>::new()));
    let (started_tx, started_rx) = mpsc::channel();
    let (release_tx, release_rx) = mpsc::channel();

    let blocker = worker.run(move || {
        started_tx
            .send(())
            .expect("blocking task should publish startup");
        release_rx.recv().expect("release should arrive");
        Ok::<_, VThreadError>(())
    })?;

    started_rx
        .recv_timeout(Duration::from_secs(1))
        .expect("blocking task should start");

    let first_completion = HostAsyncCompletion::host_io(&worker, "uv.poll.ready.first");
    let first_callback = first_completion
        .dispatch({
            let events = events.clone();
            move || {
                events
                    .lock()
                    .expect("events mutex poisoned")
                    .push("callback-1");
                Ok::<_, VThreadError>(())
            }
        })
        .map_err(|error| VThreadError::Rejected(error.to_string()))?;
    let second_completion = HostAsyncCompletion::host_io(&worker, "uv.poll.ready.second");
    let second_callback = second_completion
        .dispatch({
            let events = events.clone();
            move || {
                events
                    .lock()
                    .expect("events mutex poisoned")
                    .push("callback-2");
                Ok::<_, VThreadError>(())
            }
        })
        .map_err(|error| VThreadError::Rejected(error.to_string()))?;
    let timer = worker.set_timeout(Duration::ZERO, {
        let events = events.clone();
        move || {
            events.lock().expect("events mutex poisoned").push("timer");
            Ok::<_, VThreadError>(())
        }
    })?;

    release_tx.send(()).expect("release should send");
    blocker.join()?;
    first_callback.join()?;
    timer.join()?;
    second_callback.join()?;

    let events = events.lock().expect("events mutex poisoned").clone();
    let timer_index = events
        .iter()
        .position(|event| *event == "timer")
        .expect("timer event should be present");
    let callback_one_index = events
        .iter()
        .position(|event| *event == "callback-1")
        .expect("first callback should be present");
    let callback_two_index = events
        .iter()
        .position(|event| *event == "callback-2")
        .expect("second callback should be present");
    assert!(callback_one_index < callback_two_index);
    assert!(timer_index < callback_two_index);
    let telemetry = worker.telemetry();
    assert_eq!(telemetry.accepted_async_callbacks, 2);
    assert_eq!(telemetry.fulfilled_async_callbacks, 2);
    assert_eq!(telemetry.accepted_timers, 1);
    assert_eq!(telemetry.fulfilled_timers, 1);

    shutdown(&worker);
    Ok(())
}

#[test]
fn closing_pending_host_completion_wakes_waiters_and_emits_destroy_once() -> VThreadResult<()> {
    let async_context = AsyncContextRuntime::new();
    let worker = VThread::with_name_and_async_context(
        Some("closing-host-io".to_string()),
        async_context.clone(),
    );

    async_context.enter_bootstrap_scope(AsyncContextDomain::MainThread, || {
        let completion = HostAsyncCompletion::host_io(&worker, "uv.poll.cancelled");
        let (started_tx, started_rx) = mpsc::channel();

        let waiter = worker.run({
            let completion = completion.clone();
            move || {
                started_tx
                    .send(())
                    .expect("host completion close wait should signal startup");
                completion.wait()?;
                Ok::<_, VThreadError>(())
            }
        })?;

        started_rx
            .recv_timeout(Duration::from_secs(1))
            .expect("host completion close wait should start");
        wait_until(Duration::from_secs(1), || {
            completion.snapshot().waiting.len() == 1
        });

        assert!(completion.close(Some("cancelled by runtime".to_string())));
        assert!(!completion.close(Some("second close".to_string())));
        assert_eq!(
            waiter.join(),
            Err(VThreadError::Rejected(
                "host async completion is closed: cancelled by runtime".to_string()
            ))
        );
        assert!(matches!(
            completion.dispatch(|| Ok::<_, VThreadError>(())),
            Err(HostAsyncCompletionError::Closed {
                reason: Some(reason),
            }) if reason == "cancelled by runtime"
        ));

        let completion_events = async_context
            .take_hook_events()
            .into_iter()
            .filter(|event| event.resource_kind == AsyncResourceKind::IoHandle)
            .collect::<Vec<_>>();
        assert_eq!(
            completion_events
                .iter()
                .map(|event| event.kind)
                .collect::<Vec<_>>(),
            vec![AsyncHookEventKind::Init, AsyncHookEventKind::Destroy]
        );
        Ok::<_, VThreadError>(())
    })?;

    shutdown(&worker);
    Ok(())
}
