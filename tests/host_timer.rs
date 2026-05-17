use std::sync::mpsc;
use std::time::{Duration, Instant};

use ts4::runtime::async_context::{
    AsyncContextDomain, AsyncContextRuntime, AsyncContextValue, AsyncHookEventKind,
    AsyncLocalStorageKey, AsyncResourceKind,
};
use ts4::runtime::host_timer::{HostTimerRuntime, HostTimerTaskState};
use ts4::runtime::vthread::{ShutdownRequest, VThread, VThreadError, VThreadResult};

fn shutdown(vthread: &VThread) {
    let shutdown = vthread.shutdown(ShutdownRequest::drain());
    shutdown.wait();
}

#[test]
fn host_timeout_preserves_async_context_and_reports_telemetry() -> VThreadResult<()> {
    let async_context = AsyncContextRuntime::new();
    let worker = VThread::with_name_and_async_context(
        Some("host-timeout-worker".to_string()),
        async_context.clone(),
    );
    let runtime = HostTimerRuntime::new().expect("host timer runtime should initialize");
    let storage = AsyncLocalStorageKey::new();
    let worker_domain = AsyncContextDomain::VThread(worker.id());

    async_context.enter_bootstrap_scope(AsyncContextDomain::MainThread, || {
        async_context.run_with_binding(
            &storage,
            AsyncContextValue::owned(String::from("timer-store")),
            || {
                let submit_async_id = async_context.execution_async_id();
                let submitted_at = Instant::now();
                let task = runtime
                    .set_timeout(&worker, Duration::from_millis(20), {
                        let async_context = async_context.clone();
                        let storage = storage.clone();
                        move || {
                            let snapshot = async_context.current_snapshot().expect(
                                "host timeout callback should install its stored async snapshot",
                            );
                            assert_eq!(snapshot.home_domain(), worker_domain);
                            assert_eq!(snapshot.trigger_async_id(), submit_async_id);
                            let store = async_context
                                .get_store(&storage)
                                .expect("host timeout should observe the captured binding");
                            assert_eq!(
                                store.downcast_ref::<String>().map(String::as_str),
                                Some("timer-store")
                            );
                            Ok::<_, VThreadError>(snapshot.async_id())
                        }
                    })
                    .expect("host timeout should submit");
                let callback_async_id = task.clone().join()?;
                assert!(submitted_at.elapsed() >= Duration::from_millis(10));

                let task_telemetry = task.telemetry_snapshot();
                assert_eq!(task_telemetry.state, HostTimerTaskState::Fulfilled);
                assert_eq!(task_telemetry.delay, Duration::from_millis(20));
                assert_eq!(task_telemetry.fire_count, 1);
                assert!(task_telemetry.last_lateness.is_some());
                assert_eq!(task_telemetry.callback_async_id, Some(callback_async_id));
                assert_eq!(
                    task_telemetry.callback_trigger_async_id,
                    Some(submit_async_id)
                );
                assert_eq!(task_telemetry.callback_home_domain, Some(worker_domain));
                assert_eq!(task_telemetry.last_error, None);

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
                        .all(|event| event.resource_kind == AsyncResourceKind::Timer)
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
                assert_eq!(runtime_telemetry.pending_timeouts, 0);
                assert_eq!(runtime_telemetry.pending_intervals, 0);
                assert_eq!(runtime_telemetry.submitted_timeouts, 1);
                assert_eq!(runtime_telemetry.submitted_intervals, 0);
                assert_eq!(runtime_telemetry.fired_timeouts, 1);
                assert_eq!(runtime_telemetry.fired_intervals, 0);
                assert_eq!(runtime_telemetry.cancelled_timeouts, 0);
                assert_eq!(runtime_telemetry.cancelled_intervals, 0);
                assert_eq!(runtime_telemetry.dispatch_failures, 0);
                assert!(runtime_telemetry.last_lateness.is_some());
                Ok::<_, VThreadError>(())
            },
        )
    })?;

    shutdown(&worker);
    Ok(())
}

#[test]
fn host_interval_reuses_one_async_resource_until_clear() -> VThreadResult<()> {
    let async_context = AsyncContextRuntime::new();
    let worker = VThread::with_name_and_async_context(
        Some("host-interval-worker".to_string()),
        async_context.clone(),
    );
    let runtime = HostTimerRuntime::new().expect("host timer runtime should initialize");
    let storage = AsyncLocalStorageKey::new();
    let worker_domain = AsyncContextDomain::VThread(worker.id());
    let (fire_tx, fire_rx) = mpsc::channel();

    async_context.enter_bootstrap_scope(AsyncContextDomain::MainThread, || {
        async_context.run_with_binding(
            &storage,
            AsyncContextValue::owned(String::from("interval-store")),
            || {
                let submit_async_id = async_context.execution_async_id();
                let interval = runtime
                    .set_interval(&worker, Duration::from_millis(10), {
                        let async_context = async_context.clone();
                        let storage = storage.clone();
                        let fire_tx = fire_tx.clone();
                        move || {
                            let snapshot = async_context.current_snapshot().expect(
                                "host interval callback should install its stored async snapshot",
                            );
                            let store = async_context
                                .get_store(&storage)
                                .expect("host interval should observe the captured binding");
                            fire_tx
                                .send((
                                    snapshot.async_id(),
                                    snapshot.trigger_async_id(),
                                    snapshot.home_domain(),
                                    store.downcast_ref::<String>().cloned(),
                                ))
                                .expect("interval callback should publish its observed snapshot");
                            Ok::<_, VThreadError>(())
                        }
                    })
                    .expect("host interval should submit");

                let first = fire_rx
                    .recv_timeout(Duration::from_secs(1))
                    .expect("first interval fire should arrive");
                let second = fire_rx
                    .recv_timeout(Duration::from_secs(1))
                    .expect("second interval fire should arrive");
                assert_eq!(first.0, second.0);
                assert_eq!(first.1, submit_async_id);
                assert_eq!(second.1, submit_async_id);
                assert_eq!(first.2, worker_domain);
                assert_eq!(second.2, worker_domain);
                assert_eq!(first.3.as_deref(), Some("interval-store"));
                assert_eq!(second.3.as_deref(), Some("interval-store"));

                assert!(interval.clear(Some("stop interval".to_string())));
                assert_eq!(
                    interval.clone().wait(),
                    Err(VThreadError::Cancelled {
                        reason: Some("stop interval".to_string()),
                    })
                );
                assert_eq!(
                    fire_rx.recv_timeout(Duration::from_millis(40)),
                    Err(mpsc::RecvTimeoutError::Timeout)
                );

                let interval_telemetry = interval.telemetry_snapshot();
                assert_eq!(interval_telemetry.state, HostTimerTaskState::Cancelled);
                assert_eq!(interval_telemetry.fire_count, 2);
                assert_eq!(interval_telemetry.callback_async_id, Some(first.0));
                assert_eq!(
                    interval_telemetry.callback_trigger_async_id,
                    Some(submit_async_id)
                );
                assert_eq!(interval_telemetry.callback_home_domain, Some(worker_domain));

                let runtime_telemetry = runtime.telemetry_snapshot();
                assert_eq!(runtime_telemetry.pending_timeouts, 0);
                assert_eq!(runtime_telemetry.pending_intervals, 0);
                assert_eq!(runtime_telemetry.submitted_timeouts, 0);
                assert_eq!(runtime_telemetry.submitted_intervals, 1);
                assert!(runtime_telemetry.fired_intervals >= 2);
                assert_eq!(runtime_telemetry.cancelled_intervals, 1);
                Ok::<_, VThreadError>(())
            },
        )
    })?;

    shutdown(&worker);
    Ok(())
}

#[test]
fn clearing_running_host_interval_emits_destroy_before_wait_returns() -> VThreadResult<()> {
    let async_context = AsyncContextRuntime::new();
    let worker = VThread::with_name_and_async_context(
        Some("host-interval-running-clear-worker".to_string()),
        async_context.clone(),
    );
    let runtime = HostTimerRuntime::new().expect("host timer runtime should initialize");
    let worker_domain = AsyncContextDomain::VThread(worker.id());
    let (fire_tx, fire_rx) = mpsc::channel();
    let (second_started_tx, second_started_rx) = mpsc::channel();
    let (second_release_tx, second_release_rx) = mpsc::channel();

    async_context.enter_bootstrap_scope(AsyncContextDomain::MainThread, || {
        let submit_async_id = async_context.execution_async_id();
        let mut fire_count = 0usize;
        let interval = runtime
            .set_interval(&worker, Duration::from_millis(10), {
                let async_context = async_context.clone();
                move || {
                    fire_count += 1;
                    let snapshot = async_context
                        .current_snapshot()
                        .expect("host interval callback should install its stored async snapshot");
                    fire_tx
                        .send(snapshot.async_id())
                        .expect("interval callback should publish its async id");
                    if fire_count == 2 {
                        second_started_tx
                            .send(())
                            .expect("second interval fire should signal");
                        second_release_rx
                            .recv()
                            .expect("second interval release should arrive");
                    }
                    Ok::<_, VThreadError>(())
                }
            })
            .expect("host interval should submit");

        let first_async_id = fire_rx
            .recv_timeout(Duration::from_secs(1))
            .expect("first interval fire should arrive");
        second_started_rx
            .recv_timeout(Duration::from_secs(1))
            .expect("second interval fire should begin");
        let second_async_id = fire_rx
            .recv_timeout(Duration::from_secs(1))
            .expect("second interval fire should publish its async id");
        assert_eq!(first_async_id, second_async_id);

        assert!(interval.clear(Some("stop running interval".to_string())));
        second_release_tx
            .send(())
            .expect("second interval release should send");
        assert_eq!(
            interval.wait(),
            Err(VThreadError::Cancelled {
                reason: Some("stop running interval".to_string()),
            })
        );
        assert!(matches!(
            fire_rx.recv_timeout(Duration::from_millis(40)),
            Err(mpsc::RecvTimeoutError::Timeout) | Err(mpsc::RecvTimeoutError::Disconnected)
        ));

        let interval_events = async_context
            .take_hook_events()
            .into_iter()
            .filter(|event| event.async_id == first_async_id)
            .collect::<Vec<_>>();
        assert_eq!(
            interval_events
                .iter()
                .map(|event| event.kind)
                .collect::<Vec<_>>(),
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
    })?;

    shutdown(&worker);
    Ok(())
}

#[test]
fn dropping_runtime_cancels_pending_timeouts_and_intervals() {
    let worker = VThread::with_name(Some("host-timer-drop-worker".to_string()));
    let (timeout, interval) = {
        let runtime = HostTimerRuntime::new().expect("host timer runtime should initialize");
        let timeout = runtime
            .set_timeout(&worker, Duration::from_secs(5), || {
                Ok::<_, VThreadError>(1usize)
            })
            .expect("pending timeout should submit");
        let interval = runtime
            .set_interval(
                &worker,
                Duration::from_secs(5),
                || Ok::<_, VThreadError>(()),
            )
            .expect("pending interval should submit");
        (timeout, interval)
    };

    assert_eq!(
        timeout.join(),
        Err(VThreadError::Cancelled {
            reason: Some("host timer runtime dropped".to_string()),
        })
    );
    assert_eq!(
        interval.wait(),
        Err(VThreadError::Cancelled {
            reason: Some("host timer runtime dropped".to_string()),
        })
    );

    shutdown(&worker);
}
