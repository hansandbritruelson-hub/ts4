#[cfg(any(unix, windows))]
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

#[cfg(any(unix, windows))]
use ts4::runtime::async_context::{
    AsyncContextDomain, AsyncContextRuntime, AsyncContextValue, AsyncHookEventKind,
    AsyncLocalStorageKey, AsyncResourceKind,
};
#[cfg(any(unix, windows))]
use ts4::runtime::host_async::HostAsyncCompletion;
#[cfg(windows)]
use ts4::runtime::host_event::HostEvent;
#[cfg(unix)]
use ts4::runtime::host_event::HostEventInterest;
use ts4::runtime::host_event::{HostEventBackendKind, HostEventPoller, HostEventToken};
#[cfg(any(unix, windows))]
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

#[cfg(unix)]
struct Pipe {
    read_fd: libc::c_int,
    write_fd: libc::c_int,
}

#[cfg(unix)]
impl Pipe {
    fn new() -> Self {
        let mut fds = [0; 2];
        let result = unsafe { libc::pipe(fds.as_mut_ptr()) };
        assert_eq!(result, 0, "pipe should be created successfully");
        Self {
            read_fd: fds[0],
            write_fd: fds[1],
        }
    }

    fn write_byte(&self, byte: u8) {
        let written = unsafe {
            libc::write(
                self.write_fd,
                (&byte as *const u8).cast::<libc::c_void>(),
                1usize,
            )
        };
        assert_eq!(written, 1, "pipe write should publish one byte");
    }

    fn read_byte(&self) -> u8 {
        let mut byte = 0u8;
        let read = unsafe {
            libc::read(
                self.read_fd,
                (&mut byte as *mut u8).cast::<libc::c_void>(),
                1usize,
            )
        };
        assert_eq!(read, 1, "pipe read should consume one byte");
        byte
    }
}

#[cfg(unix)]
impl Drop for Pipe {
    fn drop(&mut self) {
        unsafe {
            libc::close(self.read_fd);
            libc::close(self.write_fd);
        }
    }
}

#[test]
fn platform_default_host_event_backend_matches_the_target() {
    #[cfg(any(
        target_os = "macos",
        target_os = "ios",
        target_os = "freebsd",
        target_os = "openbsd",
        target_os = "netbsd",
        target_os = "dragonfly"
    ))]
    assert_eq!(
        HostEventBackendKind::platform_default(),
        HostEventBackendKind::Kqueue
    );

    #[cfg(any(target_os = "linux", target_os = "android"))]
    assert_eq!(
        HostEventBackendKind::platform_default(),
        HostEventBackendKind::Epoll
    );

    #[cfg(windows)]
    assert_eq!(
        HostEventBackendKind::platform_default(),
        HostEventBackendKind::Iocp
    );
}

#[cfg(windows)]
#[test]
fn windows_iocp_poller_reports_posted_events_and_telemetry() {
    let poller =
        HostEventPoller::new("host-event-iocp").expect("IOCP host-event poller should initialize");
    let token = HostEventToken::new(41);
    poller
        .post_event(HostEvent {
            token,
            readable: true,
            writable: true,
            eof: true,
            error_code: Some(123),
            ..HostEvent::default()
        })
        .expect("posted IOCP event should queue successfully");

    let events = poller
        .poll(Some(Duration::from_secs(1)))
        .expect("posted IOCP event should be observed");
    assert_eq!(events.len(), 1);
    let event = events
        .iter()
        .find(|event| event.token == token)
        .expect("posted IOCP event should be present");
    assert!(event.readable);
    assert!(event.writable);
    assert!(!event.wake);
    assert!(event.eof);
    assert_eq!(event.error_code, Some(123));

    let telemetry = poller.telemetry();
    assert_eq!(telemetry.snapshot.poll_calls, 1);
    assert_eq!(telemetry.snapshot.poll_errors, 0);
    assert_eq!(telemetry.snapshot.total_ready_events, 1);
    assert_eq!(telemetry.snapshot.readable_events, 1);
    assert_eq!(telemetry.snapshot.writable_events, 1);
    assert_eq!(telemetry.snapshot.eof_events, 1);
    assert_eq!(telemetry.snapshot.error_events, 1);
    assert_eq!(telemetry.snapshot.wake_events, 0);
    assert_eq!(telemetry.poll_latency.samples(), 1);
}

#[cfg(any(
    target_os = "macos",
    target_os = "ios",
    target_os = "freebsd",
    target_os = "openbsd",
    target_os = "netbsd",
    target_os = "dragonfly",
    target_os = "linux",
    target_os = "android"
))]
#[test]
fn platform_poller_reports_readable_pipe_events_and_one_shot_delivery() {
    let poller = HostEventPoller::new("host-event-test")
        .expect("platform host-event poller should initialize");
    let token = HostEventToken::new(41);
    let pipe = Pipe::new();

    poller
        .register_fd(
            token,
            pipe.read_fd,
            HostEventInterest::readable().with_one_shot(true),
        )
        .expect("pipe read end should register");

    let writer = thread::spawn(move || {
        thread::sleep(Duration::from_millis(20));
        pipe.write_byte(b'x');
        pipe
    });

    let events = poller
        .poll(Some(Duration::from_secs(1)))
        .expect("platform poll should return readiness");
    let readable = events
        .iter()
        .find(|event| event.token == token)
        .expect("readable event should be present");
    assert_eq!(
        poller.backend_kind(),
        HostEventBackendKind::platform_default()
    );
    assert!(readable.readable);
    assert!(!readable.writable);
    assert!(!readable.wake);
    assert!(!readable.eof);
    assert_eq!(readable.error_code, None);

    let follow_up = poller
        .poll(Some(Duration::from_millis(20)))
        .expect("one-shot registration should allow an empty follow-up poll");
    assert!(
        follow_up.iter().all(|event| event.token != token),
        "one-shot registration should not fire again until re-armed"
    );

    let _ = writer.join().expect("writer thread should complete");
}

#[cfg(any(
    target_os = "macos",
    target_os = "ios",
    target_os = "freebsd",
    target_os = "openbsd",
    target_os = "netbsd",
    target_os = "dragonfly",
    target_os = "linux",
    target_os = "android"
))]
#[test]
fn platform_poller_can_reregister_a_one_shot_fd_after_delivery() {
    let poller = HostEventPoller::new("host-event-reregister")
        .expect("platform host-event poller should initialize");
    let token = HostEventToken::new(52);
    let pipe = Pipe::new();

    poller
        .register_fd(
            token,
            pipe.read_fd,
            HostEventInterest::readable().with_one_shot(true),
        )
        .expect("pipe read end should register");
    pipe.write_byte(b'a');

    let initial = poller
        .poll(Some(Duration::from_secs(1)))
        .expect("initial one-shot poll should return readiness");
    assert!(
        initial
            .iter()
            .any(|event| event.token == token && event.readable)
    );
    assert_eq!(pipe.read_byte(), b'a');

    poller
        .reregister_fd(
            token,
            pipe.read_fd,
            HostEventInterest::readable().with_one_shot(true),
        )
        .expect("reregistering the one-shot token should succeed");
    pipe.write_byte(b'b');

    let rearmed = poller
        .poll(Some(Duration::from_secs(1)))
        .expect("re-armed one-shot poll should return readiness");
    assert!(
        rearmed
            .iter()
            .any(|event| event.token == token && event.readable)
    );
    assert_eq!(pipe.read_byte(), b'b');
}

#[cfg(any(
    target_os = "macos",
    target_os = "ios",
    target_os = "freebsd",
    target_os = "openbsd",
    target_os = "netbsd",
    target_os = "dragonfly",
    target_os = "linux",
    target_os = "android"
))]
#[test]
fn platform_poller_deregisters_fds_without_reporting_follow_up_events() {
    let poller = HostEventPoller::new("host-event-deregister")
        .expect("platform host-event poller should initialize");
    let token = HostEventToken::new(63);
    let pipe = Pipe::new();

    poller
        .register_fd(token, pipe.read_fd, HostEventInterest::readable())
        .expect("pipe read end should register");
    poller
        .deregister_fd(token)
        .expect("registered token should deregister cleanly");
    pipe.write_byte(b'z');

    let events = poller
        .poll(Some(Duration::from_millis(20)))
        .expect("deregistered fd should allow an empty follow-up poll");
    assert!(
        events.iter().all(|event| event.token != token),
        "deregistered registration should not report readiness"
    );
}

#[cfg(any(
    target_os = "macos",
    target_os = "ios",
    target_os = "freebsd",
    target_os = "openbsd",
    target_os = "netbsd",
    target_os = "dragonfly",
    target_os = "linux",
    target_os = "android"
))]
#[test]
fn platform_poller_telemetry_tracks_poll_latency_and_registration_depth() {
    let poller = HostEventPoller::new("host-event-telemetry")
        .expect("platform host-event poller should initialize");
    let token = HostEventToken::new(71);
    let pipe = Pipe::new();

    poller
        .register_fd(
            token,
            pipe.read_fd,
            HostEventInterest::readable().with_one_shot(true),
        )
        .expect("pipe read end should register");
    let after_register = poller.telemetry();
    assert_eq!(after_register.snapshot.current_registration_depth, 1);
    assert_eq!(after_register.snapshot.max_registration_depth, 1);

    let writer = thread::spawn(move || {
        thread::sleep(Duration::from_millis(20));
        pipe.write_byte(b't');
        pipe
    });

    let first = poller
        .poll(Some(Duration::from_secs(1)))
        .expect("first poll should return readiness");
    assert!(
        first
            .iter()
            .any(|event| event.token == token && event.readable && !event.is_wake())
    );

    let second = poller
        .poll(Some(Duration::from_millis(20)))
        .expect("second poll should be allowed to time out");
    assert!(second.iter().all(|event| event.token != token));

    poller
        .deregister_fd(token)
        .expect("token should deregister after telemetry poll");
    let telemetry = poller.telemetry();
    assert_eq!(telemetry.snapshot.current_registration_depth, 0);
    assert_eq!(telemetry.snapshot.max_registration_depth, 1);
    assert_eq!(telemetry.snapshot.poll_calls, 2);
    assert_eq!(telemetry.snapshot.poll_errors, 0);
    assert_eq!(telemetry.snapshot.empty_polls, 1);
    assert_eq!(telemetry.snapshot.total_ready_events, 1);
    assert_eq!(telemetry.snapshot.readable_events, 1);
    assert_eq!(telemetry.snapshot.last_ready_events_per_poll, 0);
    assert!(telemetry.snapshot.max_ready_events_per_poll >= 1);
    assert!(telemetry.snapshot.max_poll_latency >= Duration::from_millis(1));
    assert_eq!(telemetry.poll_latency.samples(), 2);
    assert!(telemetry.poll_latency.total_ns() > 0);
    assert!(telemetry.poll_latency.max() >= Duration::from_millis(1));

    let _ = writer.join().expect("writer thread should complete");
}

#[cfg(any(
    target_os = "macos",
    target_os = "ios",
    target_os = "freebsd",
    target_os = "openbsd",
    target_os = "netbsd",
    target_os = "dragonfly",
    target_os = "linux",
    target_os = "android"
))]
#[test]
fn owner_shutdown_wakes_a_blocked_host_event_poll() -> VThreadResult<()> {
    let worker = VThread::with_name(Some("host-event-owner".to_string()));
    let poller = HostEventPoller::with_vthread_owner("host-event-owner-shutdown", &worker)
        .expect("owner-backed poller should initialize");
    let (events_tx, events_rx) = mpsc::channel();

    let poller_thread = {
        let poller = poller.clone();
        thread::spawn(move || {
            let events = poller
                .poll(Some(Duration::from_secs(5)))
                .expect("shutdown should wake the blocked poll");
            events_tx
                .send(events)
                .expect("poll results should be sent back to the test");
        })
    };

    wait_until(Duration::from_secs(1), || {
        poller.snapshot().waiting.len() == 1
    });
    shutdown(&worker);

    let events = events_rx
        .recv_timeout(Duration::from_secs(1))
        .expect("shutdown wake should complete promptly");
    assert!(
        events
            .iter()
            .any(|event| { event.token == poller.wake_token() && event.is_wake() })
    );
    let telemetry = poller.telemetry();
    assert!(telemetry.snapshot.wake_requests >= 1);
    assert!(telemetry.snapshot.wake_events >= 1);
    assert_eq!(telemetry.snapshot.poll_calls, 1);
    assert_eq!(telemetry.poll_latency.samples(), 1);

    poller_thread
        .join()
        .expect("poll thread should join after shutdown wake");
    Ok(())
}

#[cfg(windows)]
#[test]
fn windows_owner_shutdown_wakes_a_blocked_host_event_poll() -> VThreadResult<()> {
    let worker = VThread::with_name(Some("host-event-owner".to_string()));
    let poller = HostEventPoller::with_vthread_owner("host-event-owner-shutdown", &worker)
        .expect("owner-backed poller should initialize");
    let (events_tx, events_rx) = mpsc::channel();

    let poller_thread = {
        let poller = poller.clone();
        thread::spawn(move || {
            let events = poller
                .poll(Some(Duration::from_secs(5)))
                .expect("shutdown should wake the blocked poll");
            events_tx
                .send(events)
                .expect("poll results should be sent back to the test");
        })
    };

    wait_until(Duration::from_secs(1), || {
        poller.snapshot().waiting.len() == 1
    });
    shutdown(&worker);

    let events = events_rx
        .recv_timeout(Duration::from_secs(1))
        .expect("shutdown wake should complete promptly");
    assert!(
        events
            .iter()
            .any(|event| { event.token == poller.wake_token() && event.is_wake() })
    );
    let telemetry = poller.telemetry();
    assert!(telemetry.snapshot.wake_requests >= 1);
    assert!(telemetry.snapshot.wake_events >= 1);
    assert_eq!(telemetry.snapshot.poll_calls, 1);
    assert_eq!(telemetry.poll_latency.samples(), 1);

    poller_thread
        .join()
        .expect("poll thread should join after shutdown wake");
    Ok(())
}

#[cfg(any(
    target_os = "macos",
    target_os = "ios",
    target_os = "freebsd",
    target_os = "openbsd",
    target_os = "netbsd",
    target_os = "dragonfly",
    target_os = "linux",
    target_os = "android"
))]
#[test]
fn platform_events_dispatch_host_async_callbacks_onto_the_owner_vthread() -> VThreadResult<()> {
    let async_context = AsyncContextRuntime::new();
    let worker = VThread::with_name_and_async_context(
        Some("host-event-worker".to_string()),
        async_context.clone(),
    );
    let storage = AsyncLocalStorageKey::new();
    let worker_domain = AsyncContextDomain::VThread(worker.id());

    async_context.enter_bootstrap_scope(AsyncContextDomain::MainThread, || {
        async_context.run_with_binding(
            &storage,
            AsyncContextValue::owned(String::from("event-store")),
            || {
                let submit_async_id = async_context.execution_async_id();
                let completion = HostAsyncCompletion::host_io(&worker, "host_event.readable");
                let pipe = Pipe::new();
                let read_fd = pipe.read_fd;
                let token = HostEventToken::new(77);
                let poller = HostEventPoller::with_vthread_owner("host-event-completion", &worker)
                    .expect("platform poller should initialize for host event completion tests");
                poller
                    .register_fd(
                        token,
                        read_fd,
                        HostEventInterest::readable().with_one_shot(true),
                    )
                    .expect("pipe read end should register");

                let (started_tx, started_rx) = mpsc::channel();
                let waiter = worker.run({
                    let completion = completion.clone();
                    move || {
                        started_tx
                            .send(())
                            .expect("completion waiter should signal startup");
                        completion.wait()?;
                        Ok::<_, VThreadError>(())
                    }
                })?;

                started_rx
                    .recv_timeout(Duration::from_secs(1))
                    .expect("completion waiter should start");
                wait_until(Duration::from_secs(1), || {
                    completion.snapshot().waiting.len() == 1
                });

                let writer = thread::spawn(move || {
                    thread::sleep(Duration::from_millis(20));
                    pipe.write_byte(b'x');
                    pipe
                });

                let events = poller
                    .poll(Some(Duration::from_secs(1)))
                    .expect("poller should return the pipe readiness event");
                assert!(
                    events.iter().any(|event| {
                        event.token == token && event.readable && !event.is_wake()
                    })
                );

                let callback = completion
                    .dispatch({
                        let async_context = async_context.clone();
                        let storage = storage.clone();
                        move || {
                            let snapshot = async_context.current_snapshot().expect(
                                "host event callback should install its stored async snapshot",
                            );
                            assert_eq!(snapshot.home_domain(), worker_domain);
                            assert_eq!(snapshot.trigger_async_id(), submit_async_id);
                            let store = async_context
                                .get_store(&storage)
                                .expect("host event callback should observe the captured binding");
                            assert_eq!(
                                store.downcast_ref::<String>().map(String::as_str),
                                Some("event-store")
                            );
                            Ok::<_, VThreadError>(snapshot.async_id())
                        }
                    })
                    .map_err(|error| VThreadError::Rejected(error.to_string()))?;

                waiter.join()?;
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
                assert!(callback_events.iter().all(|event| {
                    event.resource_kind == AsyncResourceKind::IoHandle
                        && event.trigger_async_id == submit_async_id
                }));

                let _ = writer.join().expect("writer thread should complete");
                Ok::<_, VThreadError>(())
            },
        )
    })?;

    shutdown(&worker);
    Ok(())
}

#[cfg(windows)]
#[test]
fn windows_iocp_events_dispatch_host_async_callbacks_onto_the_owner_vthread() -> VThreadResult<()> {
    let async_context = AsyncContextRuntime::new();
    let worker = VThread::with_name_and_async_context(
        Some("host-event-worker".to_string()),
        async_context.clone(),
    );
    let storage = AsyncLocalStorageKey::new();
    let worker_domain = AsyncContextDomain::VThread(worker.id());

    async_context.enter_bootstrap_scope(AsyncContextDomain::MainThread, || {
        async_context.run_with_binding(
            &storage,
            AsyncContextValue::owned(String::from("event-store")),
            || {
                let submit_async_id = async_context.execution_async_id();
                let completion = HostAsyncCompletion::host_io(&worker, "host_event.iocp");
                let token = HostEventToken::new(77);
                let poller = HostEventPoller::with_vthread_owner("host-event-completion", &worker)
                    .expect("IOCP poller should initialize for host event completion tests");

                let (started_tx, started_rx) = mpsc::channel();
                let waiter = worker.run({
                    let completion = completion.clone();
                    move || {
                        started_tx
                            .send(())
                            .expect("completion waiter should signal startup");
                        completion.wait()?;
                        Ok::<_, VThreadError>(())
                    }
                })?;

                started_rx
                    .recv_timeout(Duration::from_secs(1))
                    .expect("completion waiter should start");
                wait_until(Duration::from_secs(1), || {
                    completion.snapshot().waiting.len() == 1
                });

                poller
                    .post_event(HostEvent {
                        token,
                        readable: true,
                        ..HostEvent::default()
                    })
                    .expect("posted IOCP event should queue");
                let events = poller
                    .poll(Some(Duration::from_secs(1)))
                    .expect("poller should return the posted readiness event");
                assert!(
                    events.iter().any(|event| {
                        event.token == token && event.readable && !event.is_wake()
                    })
                );

                let callback = completion
                    .dispatch({
                        let async_context = async_context.clone();
                        let storage = storage.clone();
                        move || {
                            let snapshot = async_context.current_snapshot().expect(
                                "host event callback should install its stored async snapshot",
                            );
                            assert_eq!(snapshot.home_domain(), worker_domain);
                            assert_eq!(snapshot.trigger_async_id(), submit_async_id);
                            let store = async_context
                                .get_store(&storage)
                                .expect("host event callback should observe the captured binding");
                            assert_eq!(
                                store.downcast_ref::<String>().map(String::as_str),
                                Some("event-store")
                            );
                            Ok::<_, VThreadError>(snapshot.async_id())
                        }
                    })
                    .map_err(|error| VThreadError::Rejected(error.to_string()))?;

                waiter.join()?;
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
                assert!(callback_events.iter().all(|event| {
                    event.resource_kind == AsyncResourceKind::IoHandle
                        && event.trigger_async_id == submit_async_id
                }));
                Ok::<_, VThreadError>(())
            },
        )
    })?;

    shutdown(&worker);
    Ok(())
}
