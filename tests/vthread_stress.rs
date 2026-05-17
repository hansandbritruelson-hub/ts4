use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Barrier, Mutex as StdMutex, mpsc};
use std::thread;
use std::time::{Duration, Instant};

use ts4::runtime::sync::VThreadSemaphore;
use ts4::runtime::vthread::{
    ShutdownRequest, VThread, VThreadError, VThreadMailbox, VThreadResult, VThreadState,
};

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

fn update_max(maximum: &AtomicUsize, value: usize) {
    let mut observed = maximum.load(Ordering::Relaxed);
    while value > observed {
        match maximum.compare_exchange(observed, value, Ordering::SeqCst, Ordering::SeqCst) {
            Ok(_) => return,
            Err(next) => observed = next,
        }
    }
}

#[test]
fn concurrent_submitters_preserve_per_producer_fifo_and_single_vthread_execution()
-> VThreadResult<()> {
    const PRODUCERS: usize = 4;
    const TASKS_PER_PRODUCER: usize = 8;

    let vthread = VThread::with_name(Some("stress-serialization".to_string()));
    let start_barrier = Arc::new(Barrier::new(PRODUCERS));
    let execution_log = Arc::new(StdMutex::new(Vec::<(usize, usize)>::new()));
    let active_callbacks = Arc::new(AtomicUsize::new(0));
    let max_active_callbacks = Arc::new(AtomicUsize::new(0));

    let producers = (0..PRODUCERS)
        .map(|producer| {
            let vthread = vthread.clone();
            let start_barrier = start_barrier.clone();
            let execution_log = execution_log.clone();
            let active_callbacks = active_callbacks.clone();
            let max_active_callbacks = max_active_callbacks.clone();
            thread::spawn(move || -> VThreadResult<Vec<_>> {
                start_barrier.wait();
                let mut handles = Vec::with_capacity(TASKS_PER_PRODUCER);
                for sequence in 0..TASKS_PER_PRODUCER {
                    let execution_log = execution_log.clone();
                    let active_callbacks = active_callbacks.clone();
                    let max_active_callbacks = max_active_callbacks.clone();
                    handles.push(vthread.run(move || {
                        let active = active_callbacks.fetch_add(1, Ordering::SeqCst) + 1;
                        update_max(&max_active_callbacks, active);
                        if active != 1 {
                            active_callbacks.fetch_sub(1, Ordering::SeqCst);
                            return Err(VThreadError::rejected(
                                "same-vthread callbacks must not run concurrently",
                            ));
                        }
                        execution_log
                            .lock()
                            .expect("execution log mutex poisoned")
                            .push((producer, sequence));
                        thread::sleep(Duration::from_millis(1));
                        active_callbacks.fetch_sub(1, Ordering::SeqCst);
                        Ok::<_, VThreadError>(())
                    })?);
                }
                Ok(handles)
            })
        })
        .collect::<Vec<_>>();

    let mut handles = Vec::with_capacity(PRODUCERS * TASKS_PER_PRODUCER);
    for producer in producers {
        handles.extend(producer.join().expect("producer thread should not panic")?);
    }

    for handle in handles {
        handle.join()?;
    }

    assert_eq!(max_active_callbacks.load(Ordering::SeqCst), 1);
    let execution_log = execution_log
        .lock()
        .expect("execution log mutex poisoned")
        .clone();
    assert_eq!(execution_log.len(), PRODUCERS * TASKS_PER_PRODUCER);
    for producer in 0..PRODUCERS {
        let observed = execution_log
            .iter()
            .filter_map(|(observed_producer, sequence)| {
                (*observed_producer == producer).then_some(*sequence)
            })
            .collect::<Vec<_>>();
        assert_eq!(observed, (0..TASKS_PER_PRODUCER).collect::<Vec<_>>());
    }
    let telemetry = vthread.telemetry();
    assert_eq!(telemetry.accepted_tasks, PRODUCERS * TASKS_PER_PRODUCER);
    assert_eq!(telemetry.fulfilled_tasks, PRODUCERS * TASKS_PER_PRODUCER);

    shutdown(&vthread);
    Ok(())
}

#[test]
fn microtasks_drain_to_quiescence_before_following_macrotasks() -> VThreadResult<()> {
    let vthread = VThread::with_name(Some("stress-microtasks".to_string()));
    let events = Arc::new(StdMutex::new(Vec::<&'static str>::new()));
    let (scheduled_tx, scheduled_rx) = mpsc::channel();
    let (release_tx, release_rx) = mpsc::channel();

    let first = vthread.run({
        let vthread = vthread.clone();
        let events = events.clone();
        move || {
            events
                .lock()
                .expect("events mutex poisoned")
                .push("task-1-start");
            let nested_vthread = vthread.clone();
            let nested_events = events.clone();
            vthread.queue_microtask(move || {
                nested_events
                    .lock()
                    .expect("events mutex poisoned")
                    .push("micro-1");
                let continuation_events = nested_events.clone();
                nested_vthread.queue_await_continuation(move || {
                    continuation_events
                        .lock()
                        .expect("events mutex poisoned")
                        .push("micro-2");
                    Ok::<_, VThreadError>(())
                })?;
                Ok::<_, VThreadError>(())
            })?;
            scheduled_tx
                .send(())
                .expect("microtask scheduling notification should send");
            release_rx.recv().expect("release should arrive");
            events
                .lock()
                .expect("events mutex poisoned")
                .push("task-1-end");
            Ok::<_, VThreadError>(())
        }
    })?;

    scheduled_rx
        .recv_timeout(Duration::from_secs(1))
        .expect("first task should publish its microtasks before release");
    let second = vthread.run({
        let events = events.clone();
        move || {
            events.lock().expect("events mutex poisoned").push("task-2");
            Ok::<_, VThreadError>(())
        }
    })?;
    release_tx.send(()).expect("release should send");
    first.join()?;
    second.join()?;
    wait_until(Duration::from_secs(1), || {
        events.lock().expect("events mutex poisoned").len() == 5
    });

    let events = events.lock().expect("events mutex poisoned").clone();
    assert_eq!(
        events.as_slice(),
        &["task-1-start", "task-1-end", "micro-1", "micro-2", "task-2"]
    );

    shutdown(&vthread);
    Ok(())
}

#[test]
fn due_timers_do_not_wait_for_an_entire_task_backlog() -> VThreadResult<()> {
    let vthread = VThread::with_name(Some("stress-ready-source-fairness".to_string()));
    let events = Arc::new(StdMutex::new(Vec::<&'static str>::new()));
    let (started_tx, started_rx) = mpsc::channel();
    let (release_tx, release_rx) = mpsc::channel();

    let blocker = vthread.run(move || {
        started_tx
            .send(())
            .expect("blocking task should publish startup");
        release_rx.recv().expect("release should arrive");
        Ok::<_, VThreadError>(())
    })?;

    started_rx
        .recv_timeout(Duration::from_secs(1))
        .expect("blocking task should start");

    let task_one = vthread.run({
        let events = events.clone();
        move || {
            events.lock().expect("events mutex poisoned").push("task-1");
            Ok::<_, VThreadError>(())
        }
    })?;
    let task_two = vthread.run({
        let events = events.clone();
        move || {
            events.lock().expect("events mutex poisoned").push("task-2");
            Ok::<_, VThreadError>(())
        }
    })?;
    let timer = vthread.set_timeout(Duration::ZERO, {
        let events = events.clone();
        move || {
            events.lock().expect("events mutex poisoned").push("timer");
            Ok::<_, VThreadError>(())
        }
    })?;

    release_tx.send(()).expect("release should send");
    blocker.join()?;
    task_one.join()?;
    timer.join()?;
    task_two.join()?;

    let events = events.lock().expect("events mutex poisoned").clone();
    let timer_index = events
        .iter()
        .position(|event| *event == "timer")
        .expect("timer event should be present");
    let task_one_index = events
        .iter()
        .position(|event| *event == "task-1")
        .expect("first task event should be present");
    let task_two_index = events
        .iter()
        .position(|event| *event == "task-2")
        .expect("second task event should be present");
    assert!(task_one_index < task_two_index);
    assert!(timer_index < task_two_index);

    shutdown(&vthread);
    Ok(())
}

#[test]
fn cancel_pending_shutdown_cancels_queued_tasks_and_unfired_timers_and_rejects_late_submissions()
-> VThreadResult<()> {
    let reason = "stress shutdown";
    let vthread = VThread::with_name(Some("stress-shutdown".to_string()));
    let (started_tx, started_rx) = mpsc::channel();

    let running = vthread.run(move || -> VThreadResult<()> {
        started_tx
            .send(())
            .expect("running task should signal startup");
        loop {
            VThread::interruption_point()?;
            thread::sleep(Duration::from_millis(1));
        }
    })?;
    started_rx
        .recv_timeout(Duration::from_secs(1))
        .expect("running task should start");

    let pending_one = vthread.run_value(|| 1usize)?;
    let pending_two = vthread.run_value(|| 2usize)?;
    let timer = vthread.set_timeout(Duration::from_secs(1), || Ok::<_, VThreadError>(3usize))?;

    let shutdown = vthread.shutdown(ShutdownRequest::cancel_pending().with_reason(reason));

    assert_eq!(
        pending_one.join(),
        Err(VThreadError::Cancelled {
            reason: Some(reason.to_string()),
        })
    );
    assert_eq!(
        pending_two.join(),
        Err(VThreadError::Cancelled {
            reason: Some(reason.to_string()),
        })
    );
    assert_eq!(
        timer.join(),
        Err(VThreadError::Cancelled {
            reason: Some(reason.to_string()),
        })
    );
    match vthread.run_value(|| 99usize) {
        Err(VThreadError::InvalidState {
            requested,
            state,
            reason: Some(rejection_reason),
        }) => {
            assert_eq!(requested, "run");
            assert!(matches!(
                state,
                VThreadState::ShuttingDown | VThreadState::Terminated
            ));
            assert_eq!(rejection_reason, reason);
        }
        _ => panic!("run submissions should be rejected after shutdown begins"),
    }
    match vthread.set_timeout(Duration::ZERO, || Ok::<_, VThreadError>(4usize)) {
        Err(VThreadError::InvalidState {
            requested,
            state,
            reason: Some(rejection_reason),
        }) => {
            assert_eq!(requested, "set_timeout");
            assert!(matches!(
                state,
                VThreadState::ShuttingDown | VThreadState::Terminated
            ));
            assert_eq!(rejection_reason, reason);
        }
        _ => panic!("timer submissions should be rejected after shutdown begins"),
    }
    assert_eq!(
        running.join(),
        Err(VThreadError::Cancelled {
            reason: Some(reason.to_string()),
        })
    );
    shutdown.wait();
    assert_eq!(vthread.state(), VThreadState::Terminated);
    let telemetry = vthread.telemetry();
    assert_eq!(telemetry.cancelled_tasks, 2);
    assert_eq!(telemetry.cancelled_timers, 1);
    assert_eq!(telemetry.rejected_submissions, 1);
    assert_eq!(telemetry.rejected_timer_submissions, 1);

    Ok(())
}

#[test]
fn mailbox_preserves_per_sender_fifo_across_pending_and_buffered_receive_interleavings()
-> VThreadResult<()> {
    const SENDERS: usize = 4;
    const MESSAGES_PER_SENDER: usize = 8;
    const ENCODE_BASE: usize = 1000;

    let receiver = VThread::with_name(Some("stress-mailbox".to_string()));
    let mailbox = Arc::new(VThreadMailbox::<usize>::new(receiver.clone()));
    let delivery_log = Arc::new(StdMutex::new(Vec::<(usize, usize)>::new()));
    let total_messages = SENDERS * MESSAGES_PER_SENDER;
    let preposted_receives = total_messages / 2;

    let mut receives = Vec::with_capacity(total_messages);
    for _ in 0..preposted_receives {
        let delivery_log = delivery_log.clone();
        receives.push(mailbox.receive_map(move |encoded| {
            let producer = encoded / ENCODE_BASE;
            let sequence = encoded % ENCODE_BASE;
            delivery_log
                .lock()
                .expect("delivery log mutex poisoned")
                .push((producer, sequence));
            Ok::<_, VThreadError>(encoded)
        })?);
    }

    let start_barrier = Arc::new(Barrier::new(SENDERS));
    let senders = (0..SENDERS)
        .map(|producer| {
            let mailbox = mailbox.clone();
            let start_barrier = start_barrier.clone();
            thread::spawn(move || -> VThreadResult<()> {
                start_barrier.wait();
                for sequence in 0..MESSAGES_PER_SENDER {
                    mailbox.send(producer * ENCODE_BASE + sequence)?;
                    if sequence % 2 == 0 {
                        thread::yield_now();
                    }
                }
                Ok(())
            })
        })
        .collect::<Vec<_>>();

    for sender in senders {
        sender.join().expect("sender thread should not panic")?;
    }

    wait_until(Duration::from_secs(1), || {
        let snapshot = mailbox.snapshot();
        snapshot.pending_receives == 0
            && snapshot.buffered_messages == total_messages - preposted_receives
    });

    for _ in preposted_receives..total_messages {
        let delivery_log = delivery_log.clone();
        receives.push(mailbox.receive_map(move |encoded| {
            let producer = encoded / ENCODE_BASE;
            let sequence = encoded % ENCODE_BASE;
            delivery_log
                .lock()
                .expect("delivery log mutex poisoned")
                .push((producer, sequence));
            Ok::<_, VThreadError>(encoded)
        })?);
    }

    for receive in receives {
        receive.join()?;
    }

    let delivery_log = delivery_log
        .lock()
        .expect("delivery log mutex poisoned")
        .clone();
    assert_eq!(delivery_log.len(), total_messages);
    for producer in 0..SENDERS {
        let observed = delivery_log
            .iter()
            .filter_map(|(observed_producer, sequence)| {
                (*observed_producer == producer).then_some(*sequence)
            })
            .collect::<Vec<_>>();
        assert_eq!(observed, (0..MESSAGES_PER_SENDER).collect::<Vec<_>>());
    }
    let snapshot = mailbox.snapshot();
    assert_eq!(snapshot.pending_receives, 0);
    assert_eq!(snapshot.buffered_messages, 0);
    assert_eq!(snapshot.telemetry.sent_messages, total_messages);
    assert_eq!(snapshot.telemetry.delivered_messages, total_messages);

    shutdown(&receiver);
    Ok(())
}

#[test]
fn mailbox_owner_shutdown_cancels_pending_receives_and_rejects_future_sends() -> VThreadResult<()> {
    let reason = "receiver shutdown";
    let receiver = VThread::with_name(Some("stress-mailbox-shutdown".to_string()));
    let mailbox = VThreadMailbox::<usize>::new(receiver.clone());

    let first = mailbox.receive()?;
    let second = mailbox.receive()?;

    wait_until(Duration::from_secs(1), || {
        mailbox.snapshot().pending_receives == 2
    });

    let shutdown = receiver.shutdown(ShutdownRequest::cancel_pending().with_reason(reason));
    assert_eq!(
        first.join(),
        Err(VThreadError::Cancelled {
            reason: Some(reason.to_string()),
        })
    );
    assert_eq!(
        second.join(),
        Err(VThreadError::Cancelled {
            reason: Some(reason.to_string()),
        })
    );
    shutdown.wait();

    let snapshot = mailbox.snapshot();
    assert_eq!(snapshot.closed_reason.as_deref(), Some(reason));
    assert_eq!(snapshot.pending_receives, 0);
    assert_eq!(snapshot.telemetry.cancelled_receives, 2);
    assert_eq!(
        mailbox.send(1usize),
        Err(VThreadError::Rejected(format!(
            "mailbox is closed: {reason}"
        )))
    );

    Ok(())
}

#[test]
fn semaphore_preserves_fifo_order_under_multi_waiter_contention() -> VThreadResult<()> {
    const WAITERS: usize = 6;

    struct WaiterFixture {
        logical_id: usize,
        vthread: VThread,
        acquired_rx: mpsc::Receiver<()>,
        release_tx: mpsc::Sender<()>,
        task: ts4::runtime::vthread::VThreadTask<()>,
    }

    let semaphore = Arc::new(VThreadSemaphore::new(0));
    let acquisition_log = Arc::new(StdMutex::new(Vec::<usize>::new()));
    let mut waiters = Vec::with_capacity(WAITERS);

    for id in 0..WAITERS {
        let vthread = VThread::with_name(Some(format!("stress-semaphore-{id}")));
        let (acquired_tx, acquired_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel();
        let semaphore = semaphore.clone();
        let acquisition_log = acquisition_log.clone();
        let task = vthread.run(move || {
            let _permit = semaphore.acquire();
            acquisition_log
                .lock()
                .expect("acquisition log mutex poisoned")
                .push(id);
            acquired_tx
                .send(())
                .expect("waiter should signal permit acquisition");
            release_rx
                .recv()
                .expect("waiter should receive the release signal");
            Ok::<_, VThreadError>(())
        })?;
        waiters.push(WaiterFixture {
            logical_id: id,
            vthread,
            acquired_rx,
            release_tx,
            task,
        });
    }

    wait_until(Duration::from_secs(1), || {
        semaphore.snapshot().waiting.len() == WAITERS
    });
    let waiter_snapshot = semaphore.snapshot();
    let id_by_vthread = waiters
        .iter()
        .map(|waiter| (waiter.vthread.id(), waiter.logical_id))
        .collect::<std::collections::BTreeMap<_, _>>();
    let expected_order = waiter_snapshot
        .waiting
        .iter()
        .map(|waiter| {
            id_by_vthread[&waiter
                .participant
                .vthread_id
                .expect("semaphore waiter should come from a vthread")]
        })
        .collect::<Vec<_>>();

    semaphore.release(1);
    let mut waiters_by_id = waiters
        .into_iter()
        .map(|waiter| (waiter.logical_id, waiter))
        .collect::<std::collections::BTreeMap<_, _>>();
    let mut completed_vthreads = Vec::with_capacity(WAITERS);
    for (expected, logical_id) in expected_order.iter().copied().enumerate() {
        let waiter = waiters_by_id
            .remove(&logical_id)
            .expect("expected waiter fixture should remain available");
        waiter
            .acquired_rx
            .recv_timeout(Duration::from_secs(1))
            .expect("waiter should acquire the permit in FIFO order");
        assert_eq!(
            *acquisition_log
                .lock()
                .expect("acquisition log mutex poisoned"),
            expected_order[..=expected].to_vec()
        );
        waiter
            .release_tx
            .send(())
            .expect("release signal should send");
        waiter.task.join()?;
        completed_vthreads.push(waiter.vthread);
    }

    for vthread in completed_vthreads {
        shutdown(&vthread);
    }

    let telemetry = semaphore.telemetry();
    assert_eq!(telemetry.acquisitions, WAITERS);
    assert_eq!(telemetry.contended_acquisitions, WAITERS);
    Ok(())
}
